use std::time::{Duration, Instant};

/// Software scan-rate clock for backends without a hardware FIFO.
/// Keeps an absolute schedule so per-call jitter doesn't accumulate into drift.
pub struct Pacer {
    period: Duration,
    next: Instant,
    pub underruns: u64,
}

/// If we fall this far behind schedule, give up catching up and restart the clock.
const MAX_LAG: Duration = Duration::from_millis(5);
/// Below this, spin instead of sleeping (OS sleep granularity is ~50-100µs).
const SPIN_THRESHOLD: Duration = Duration::from_micros(200);

impl Pacer {
    pub fn new(pps: u32) -> Self {
        Self {
            period: Duration::from_secs_f64(1.0 / pps as f64),
            next: Instant::now(),
            underruns: 0,
        }
    }

    /// Block until `n` more point periods have elapsed on the schedule.
    pub fn wait_points(&mut self, n: usize) {
        self.next += self.period * n as u32;
        let now = Instant::now();
        if now > self.next + MAX_LAG {
            self.underruns += 1;
            self.next = now;
            return;
        }
        sleep_until(self.next);
    }
}

pub fn sleep_until(deadline: Instant) {
    loop {
        let now = Instant::now();
        if now >= deadline {
            return;
        }
        let remaining = deadline - now;
        if remaining > SPIN_THRESHOLD {
            std::thread::sleep(remaining - SPIN_THRESHOLD / 2);
        } else {
            std::hint::spin_loop();
        }
    }
}
