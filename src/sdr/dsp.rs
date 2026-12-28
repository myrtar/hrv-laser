//! Signal processing for the receiver: raw RTL-SDR samples (unsigned 8-bit I/Q) in, channel
//! levels, squelch and a spectrum out.
//!
//! Everything comes from short FFTs, about 200 a second whatever the sample rate: one FFT
//! gives the spectrum and every channel's power at once, and its window keeps a strong
//! signal 45 kHz away (the fox next to simplex) out of a channel far better than a cheap
//! decimating filter would. Samples between FFTs are skipped, which is fine for levels
//! sampled every 5 ms; the CPU cost doesn't grow with the sample rate.

use std::f32::consts::PI;

/// Levels are measured this often.
pub const MEASURE_HZ: f32 = 200.0;
/// A channel's width for its power: an FM voice channel's occupied bandwidth.
pub const CHANNEL_HZ: f32 = 12_000.0;
/// Squelch closes this far below where it opens (half way to the noise, if that's nearer:
/// at the noise itself it would never close).
pub const HYSTERESIS_DB: f32 = 3.0;
/// How fast the noise floor creeps up after a quiet spell drops it, so a long
/// transmission can't drag the floor up and close its own squelch.
const FLOOR_RISE_DB_PER_S: f32 = 0.05;
/// Points in the published spectrum.
pub const SPECTRUM_POINTS: usize = 128;
/// The usable part of the captured band, each side of the centre (the edges roll off).
pub const USABLE: f32 = 0.4;

/// A complex sample.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct C {
    pub re: f32,
    pub im: f32,
}

impl C {
    #[inline]
    pub fn mul(self, o: C) -> C {
        C { re: self.re * o.re - self.im * o.im, im: self.re * o.im + self.im * o.re }
    }
    #[inline]
    pub fn add(self, o: C) -> C {
        C { re: self.re + o.re, im: self.im + o.im }
    }
    #[inline]
    pub fn norm(self) -> f32 {
        self.re * self.re + self.im * self.im
    }
}

/// An in-place radix-2 FFT of a fixed power-of-two size.
pub struct Fft {
    n: usize,
    twiddles: Vec<C>,
    rev: Vec<usize>,
}

impl Fft {
    pub fn new(n: usize) -> Self {
        assert!(n.is_power_of_two() && n >= 2);
        let bits = n.trailing_zeros();
        let rev = (0..n).map(|i| i.reverse_bits() >> (usize::BITS - bits)).collect();
        let twiddles = (0..n / 2).map(|k| {
            let a = -2.0 * PI * k as f32 / n as f32;
            C { re: a.cos(), im: a.sin() }
        });
        Self { n, twiddles: twiddles.collect(), rev }
    }

    pub fn run(&self, x: &mut [C]) {
        let n = self.n;
        for i in 0..n {
            let j = self.rev[i];
            if i < j {
                x.swap(i, j);
            }
        }
        let mut len = 2;
        while len <= n {
            let step = n / len;
            for start in (0..n).step_by(len) {
                for k in 0..len / 2 {
                    let w = self.twiddles[k * step];
                    let a = x[start + k];
                    let b = x[start + k + len / 2].mul(w);
                    x[start + k] = C { re: a.re + b.re, im: a.im + b.im };
                    x[start + k + len / 2] = C { re: a.re - b.re, im: a.im - b.im };
                }
            }
            len *= 2;
        }
    }
}

/// FFT size for a sample rate: bins about 500 Hz wide, so a 12 kHz channel is ~24 bins.
pub fn fft_size(rate: u32) -> usize {
    ((rate as f32 / 500.0).ceil() as usize).next_power_of_two().clamp(256, 4096)
}

pub fn db(p: f32) -> f32 {
    10.0 * p.max(1e-20).log10()
}

/// One watched channel's state.
#[derive(Clone, Debug)]
pub struct Channel {
    pub open_db: f32,
    /// Smoothed level, dBFS.
    pub level: f32,
    /// Smoothed over a longer moment (~0.2 s), to compare channels by.
    pub steady: f32,
    pub floor: f32,
    pub open: bool,
    /// The bins it sums, in FFT order (wrapping for negative offsets).
    bins: Vec<usize>,
    primed: bool,
    /// Its FM audio, when something wants it (the keying trace, SSTV).
    pub audio: Option<super::audio::Audio>,
}

impl Channel {
    fn new(offset_hz: f32, open_db: f32, rate: u32, n: usize) -> Self {
        let bin_hz = rate as f32 / n as f32;
        let half = (CHANNEL_HZ / 2.0 / bin_hz).round().max(1.0) as i64;
        let centre = (offset_hz / bin_hz).round() as i64;
        let bins = (centre - half..=centre + half).map(|b| b.rem_euclid(n as i64) as usize).collect();
        Self { open_db, level: -100.0, steady: -100.0, floor: -100.0, open: false, bins, primed: false, audio: None }
    }

    /// One measurement, `dt` seconds after the last. `noise`: the band's, per bin. The floor
    /// starts from it, so a station already on the air when it's tuned in isn't taken for
    /// the noise.
    fn measure(&mut self, power: &[f32], noise: f32, dt: f32) {
        let p = db(self.bins.iter().map(|&b| power[b]).sum());
        if !self.primed {
            let floor = p.min(db(noise * self.bins.len() as f32));
            (self.level, self.steady, self.floor, self.primed) = (p, p, floor, true);
        }
        // ~25 ms smoothing: quick enough for Morse, steady enough for a needle.
        self.level += (p - self.level) * (dt / 0.025).min(1.0);
        self.steady += (p - self.steady) * (dt / 0.2).min(1.0);
        self.floor = if self.level < self.floor { self.level } else { self.floor + FLOOR_RISE_DB_PER_S * dt };
        let line = self.floor + self.open_db;
        self.open = if self.open { self.level >= line - HYSTERESIS_DB.min(self.open_db / 2.0) } else { self.level >= line };
    }
}

/// Runs FFTs over the incoming stream and keeps the channels and the spectrum.
pub struct Analyzer {
    pub rate: u32,
    n: usize,
    fft: Fft,
    window: Vec<f32>,
    /// Turns |X|² into power relative to a full-scale tone.
    scale: f32,
    /// Samples to skip between FFTs, and how many are left to skip.
    hop: usize,
    skip: usize,
    buf: Vec<C>,
    work: Vec<C>,
    power: Vec<f32>,
    /// Smoothed power per bin, for display.
    display: Vec<f32>,
    pub channels: Vec<Channel>,
    /// Measurements so far.
    pub made: usize,
    /// An I/Q byte left over from a read that ended between I and Q.
    carry: Option<u8>,
}

impl Analyzer {
    /// `channels`: (offset from centre in Hz, open_db, whether to demodulate its audio).
    pub fn new(rate: u32, channels: &[(f32, f32, bool)]) -> Self {
        let n = fft_size(rate);
        let window: Vec<f32> = (0..n).map(|i| 0.5 - 0.5 * (2.0 * PI * i as f32 / n as f32).cos()).collect();
        let sum: f32 = window.iter().sum();
        let hop = ((rate as f32 / MEASURE_HZ) as usize).saturating_sub(n);
        Self {
            rate,
            n,
            fft: Fft::new(n),
            scale: 1.0 / (sum * sum),
            window,
            hop,
            skip: 0,
            buf: Vec::with_capacity(n),
            work: vec![C::default(); n],
            power: vec![0.0; n],
            display: vec![0.0; n],
            channels: channels
                .iter()
                .map(|&(off, open, audio)| {
                    let mut c = Channel::new(off, open, rate, n);
                    c.audio = audio.then(|| super::audio::Audio::new(off, rate));
                    c
                })
                .collect(),
            made: 0,
            carry: None,
        }
    }

    /// Feeds raw `rtl_sdr` bytes (I, Q, I, Q ... unsigned, 127.5 = zero). Returns how many
    /// measurements were made.
    pub fn feed(&mut self, bytes: &[u8]) -> usize {
        // Keeps I and Q paired across reads that end on an odd byte.
        let joined;
        let mut bytes = match self.carry.take() {
            Some(b) => {
                joined = [&[b][..], bytes].concat();
                &joined[..]
            }
            None => bytes,
        };
        if bytes.len() % 2 == 1 {
            self.carry = bytes.last().copied();
            bytes = &bytes[..bytes.len() - 1];
        }
        // Audio needs every sample; the FFTs below skip between measurements.
        if self.channels.iter().any(|c| c.audio.is_some()) {
            for pair in bytes.as_chunks::<2>().0 {
                let s = C { re: (pair[0] as f32 - 127.5) / 127.5, im: (pair[1] as f32 - 127.5) / 127.5 };
                for a in self.channels.iter_mut().filter_map(|c| c.audio.as_mut()) {
                    a.push(s);
                }
            }
        }
        let mut made = 0;
        let mut i = 0;
        while i + 1 < bytes.len() {
            if self.skip > 0 {
                let jump = self.skip.min((bytes.len() - i) / 2);
                self.skip -= jump;
                i += jump * 2;
                continue;
            }
            let s = C { re: (bytes[i] as f32 - 127.5) / 127.5, im: (bytes[i + 1] as f32 - 127.5) / 127.5 };
            self.buf.push(s);
            i += 2;
            if self.buf.len() == self.n {
                self.measure();
                self.buf.clear();
                self.skip = self.hop;
                made += 1;
            }
        }
        made
    }

    /// Feeds complex samples directly (tests, synthetic sources).
    #[cfg(test)]
    pub fn feed_complex(&mut self, samples: &[C]) -> usize {
        let bytes: Vec<u8> = samples
            .iter()
            .flat_map(|s| [(s.re * 127.5 + 127.5).round().clamp(0.0, 255.0) as u8, (s.im * 127.5 + 127.5).round().clamp(0.0, 255.0) as u8])
            .collect();
        self.feed(&bytes)
    }

    fn measure(&mut self) {
        let mean = {
            let (re, im) = self.buf.iter().fold((0.0, 0.0), |(a, b), s| (a + s.re, b + s.im));
            C { re: re / self.n as f32, im: im / self.n as f32 }
        };
        for (k, s) in self.buf.iter().enumerate() {
            // The RTL's DC offset taken out before the window.
            self.work[k] = C { re: (s.re - mean.re) * self.window[k], im: (s.im - mean.im) * self.window[k] };
        }
        self.fft.run(&mut self.work);
        for (p, x) in self.power.iter_mut().zip(&self.work) {
            *p = x.norm() * self.scale;
        }
        self.made += 1;
        let noise = if self.channels.iter().all(|c| c.primed) { 0.0 } else { self.noise() };
        let dt = 1.0 / MEASURE_HZ;
        for c in &mut self.channels {
            c.measure(&self.power, noise, dt);
        }
        for (d, p) in self.display.iter_mut().zip(&self.power) {
            *d += (*p - *d) * 0.15;
        }
    }

    /// The band's noise now, power per bin: from the middle one, which the stations in the
    /// band are too narrow to reach. (Noise power's median is ln 2 of its mean.)
    fn noise(&self) -> f32 {
        let (n, half) = (self.n as i64, (USABLE * self.n as f32) as i64);
        let mut bins: Vec<f32> = (-half..half).filter(|b| b.abs() > 2).map(|b| self.power[b.rem_euclid(n) as usize]).collect();
        bins.sort_by(f32::total_cmp);
        bins[bins.len() / 2] / std::f32::consts::LN_2
    }

    /// The spectrum across the usable band, low to high frequency, in dBFS per bin,
    /// `SPECTRUM_POINTS` wide (each point the loudest bin it covers, so narrow carriers
    /// still show). Also its edges as offsets from the centre, Hz.
    pub fn spectrum(&self) -> (Vec<f32>, f32, f32) {
        let n = self.n as i64;
        let half = (USABLE * n as f32) as i64;
        let bins: Vec<f32> = (-half..half)
            .map(|b| {
                // The few bins at DC are the RTL's own spur: show their neighbours instead.
                let b = match b {
                    -2..=0 => -3,
                    1..=2 => 3,
                    _ => b,
                };
                self.display[b.rem_euclid(n) as usize]
            })
            .collect();
        let per = bins.len() as f32 / SPECTRUM_POINTS as f32;
        let points = (0..SPECTRUM_POINTS)
            .map(|i| {
                let (a, b) = ((i as f32 * per) as usize, (((i + 1) as f32 * per) as usize).max((i as f32 * per) as usize + 1));
                db(bins[a..b.min(bins.len())].iter().copied().fold(0.0, f32::max))
            })
            .collect();
        let bin_hz = self.rate as f32 / self.n as f32;
        (points, -half as f32 * bin_hz, half as f32 * bin_hz)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tone at `hz` from the centre, `amp` full scale, plus a little noise.
    fn tone(rate: u32, hz: f32, amp: f32, n: usize, seed: &mut u32) -> Vec<C> {
        (0..n)
            .map(|i| {
                *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noise = ((*seed >> 8) as f32 / (1 << 24) as f32 - 0.5) * 0.02;
                let a = 2.0 * PI * hz * i as f32 / rate as f32;
                C { re: amp * a.cos() + noise, im: amp * a.sin() - noise }
            })
            .collect()
    }

    #[test]
    fn fft_finds_a_tone_in_its_bin() {
        let f = Fft::new(64);
        let mut x: Vec<C> = (0..64).map(|i| {
            let a = 2.0 * PI * 5.0 * i as f32 / 64.0;
            C { re: a.cos(), im: a.sin() }
        }).collect();
        f.run(&mut x);
        let loudest = (0..64).max_by(|&a, &b| x[a].norm().total_cmp(&x[b].norm())).unwrap();
        assert_eq!(loudest, 5);
        assert!((x[5].norm().sqrt() - 64.0).abs() < 1e-2);
    }

    #[test]
    fn a_carrier_opens_its_channel_and_not_its_neighbour_45_khz_away() {
        let rate = 250_000;
        let mut a = Analyzer::new(rate, &[(-60_000.0, 10.0, false), (-15_000.0, 10.0, false)]);
        let mut seed = 1;
        // Quiet: the floor settles, nothing open.
        a.feed_complex(&tone(rate, 0.0, 0.0, rate as usize, &mut seed));
        assert!(a.channels.iter().all(|c| !c.open), "{:?}", a.channels);
        let floor = a.channels[0].floor;
        // A strong carrier on the first channel (an FM transmitter, unmodulated).
        a.feed_complex(&tone(rate, -60_000.0, 0.5, rate as usize / 2, &mut seed));
        assert!(a.channels[0].open, "{:?}", a.channels[0]);
        assert!(a.channels[0].level > floor + 30.0);
        assert!(!a.channels[1].open, "45 kHz away stays shut: {:?}", a.channels[1]);
        // It ends: the channel closes, and its floor wasn't dragged up.
        a.feed_complex(&tone(rate, 0.0, 0.0, rate as usize / 2, &mut seed));
        assert!(!a.channels[0].open);
        assert!((a.channels[0].floor - floor).abs() < 1.0, "floor {} vs {floor}", a.channels[0].floor);
    }

    #[test]
    fn a_station_already_on_the_air_reads_above_the_noise() {
        let rate = 1_024_000;
        let mut a = Analyzer::new(rate, &[(100_000.0, 10.0, false), (-100_000.0, 10.0, false)]);
        a.feed_complex(&tone(rate, 100_000.0, 0.3, rate as usize / 4, &mut 1));
        assert!(a.channels[0].open && a.channels[0].steady - a.channels[0].floor > 25.0, "{:?}", a.channels[0]);
        assert!(!a.channels[1].open && a.channels[1].steady - a.channels[1].floor < 5.0, "{:?}", a.channels[1]);
    }

    #[test]
    fn the_lowest_squelch_still_closes() {
        let rate = 250_000;
        let mut a = Analyzer::new(rate, &[(50_000.0, 3.0, false)]);
        let mut seed = 3;
        a.feed_complex(&tone(rate, 50_000.0, 0.3, rate as usize / 4, &mut seed));
        assert!(a.channels[0].open);
        a.feed_complex(&tone(rate, 0.0, 0.0, rate as usize, &mut seed));
        assert!(!a.channels[0].open, "{:?}", a.channels[0]);
    }

    #[test]
    fn reads_split_between_i_and_q_stay_paired() {
        let rate = 250_000;
        let mut seed = 5;
        let bytes: Vec<u8> = tone(rate, 50_000.0, 0.5, rate as usize / 4, &mut seed)
            .iter()
            .flat_map(|s| [(s.re * 127.5 + 127.5).round() as u8, (s.im * 127.5 + 127.5).round() as u8])
            .collect();
        let (mut whole, mut split) = (Analyzer::new(rate, &[(50_000.0, 10.0, false)]), Analyzer::new(rate, &[(50_000.0, 10.0, false)]));
        whole.feed(&bytes);
        for chunk in bytes.chunks(4097) {
            split.feed(chunk);
        }
        assert!((whole.channels[0].level - split.channels[0].level).abs() < 0.5, "{} vs {}", whole.channels[0].level, split.channels[0].level);
    }

    #[test]
    fn about_200_measurements_a_second_at_any_rate() {
        for rate in [250_000, 1_024_000, 2_048_000] {
            let mut a = Analyzer::new(rate, &[]);
            let made = a.feed(&vec![127u8; rate as usize * 2]);
            assert!((150..=260).contains(&made), "{rate}: {made}");
        }
    }

    #[test]
    fn the_spectrum_shows_the_carrier_where_it_is() {
        let rate = 1_024_000;
        let mut a = Analyzer::new(rate, &[]);
        let mut seed = 7;
        a.feed_complex(&tone(rate, 200_000.0, 0.5, rate as usize / 2, &mut seed));
        let (pts, lo, hi) = a.spectrum();
        assert_eq!(pts.len(), SPECTRUM_POINTS);
        let peak = (0..pts.len()).max_by(|&x, &y| pts[x].total_cmp(&pts[y])).unwrap();
        let at = lo + (peak as f32 + 0.5) / pts.len() as f32 * (hi - lo);
        assert!((at - 200_000.0).abs() < 2.0 * (hi - lo) / pts.len() as f32, "peak at {at}");
    }
}
