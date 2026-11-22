//! Laser on/off on a GPIO pin, kept in step with the mirrors.
//!
//! The output thread knows when each point will actually reach the galvo (now plus the
//! DAC's queue latency). For every chunk it sends the on/off transitions with their
//! times; a dedicated thread waits for each time and flips the pin.
//!
//! Safety: the pin goes low when the gate is dropped (normal exit, error, panic unwind),
//! and a watchdog turns it off if the output thread stops sending (stall or crash).

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::Result;
use serde::Deserialize;

use crate::dac::{sleep_until, DacPoint};

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LaserPinConfig {
    /// BCM GPIO number (the `pinctrl` number), e.g. 12.
    pub gpio: u32,
    /// Pin low = laser on.
    #[serde(default)]
    pub active_low: bool,
    /// Shift laser switching relative to the mirrors, in µs (+ = later).
    /// Galvos lag their input; a positive shift lines the beam up with them.
    #[serde(default)]
    pub shift_us: i64,
    /// Laser forced off if the output stops scheduling for this long.
    #[serde(default = "default_watchdog_ms")]
    pub watchdog_ms: u64,
}

fn default_watchdog_ms() -> u64 {
    20
}

pub trait Pin: Send {
    fn set(&mut self, on: bool) -> Result<()>;
}

/// One chunk's worth of switching.
struct Batch {
    /// When the chunk's first point reaches the mirrors, and the laser state it needs.
    start: Instant,
    initial: bool,
    /// Transitions inside the chunk, in time order.
    events: Vec<(Instant, bool)>,
    /// When the chunk's last point has been output.
    valid_until: Instant,
}

pub struct LaserGate {
    tx: Option<Sender<Batch>>,
    handle: Option<JoinHandle<()>>,
    /// Live-adjustable (the `shift` command), so it is shared with the engine.
    shift_us: Arc<AtomicI64>,
    last: bool,
}

impl LaserGate {
    #[cfg(feature = "gpio")]
    pub fn open_gpio(cfg: &LaserPinConfig) -> Result<Self> {
        Self::spawn(Box::new(GpioPin::open(cfg)?), cfg)
    }

    pub fn spawn(pin: Box<dyn Pin>, cfg: &LaserPinConfig) -> Result<Self> {
        let (tx, rx) = mpsc::channel();
        let watchdog = Duration::from_millis(cfg.watchdog_ms);
        let handle = std::thread::Builder::new()
            .name("laser-gate".into())
            .spawn(move || run(pin, rx, watchdog))?;
        Ok(Self { tx: Some(tx), handle: Some(handle), shift_us: Arc::new(AtomicI64::new(cfg.shift_us)), last: false })
    }

    pub fn shift_handle(&self) -> Arc<AtomicI64> {
        self.shift_us.clone()
    }

    /// Schedules switching for `points`, whose first point reaches the mirrors at `start`
    /// and which follow each other every `period`.
    pub fn schedule(&mut self, points: &[DacPoint], start: Instant, period: Duration) {
        let shift_us = self.shift_us.load(Ordering::Relaxed);
        let shift = Duration::from_micros(shift_us.unsigned_abs());
        let start = if shift_us >= 0 { start + shift } else { start.checked_sub(shift).unwrap_or(start) };
        let initial = points.first().map_or(self.last, |p| p.i > 0);
        let mut state = initial;
        let mut events = Vec::new();
        for (k, p) in points.iter().enumerate() {
            let on = p.i > 0;
            if on != state {
                events.push((start + period * k as u32, on));
                state = on;
            }
        }
        self.last = state;
        let valid_until = start + period * points.len() as u32;
        if let Some(tx) = &self.tx {
            let _ = tx.send(Batch { start, initial, events, valid_until });
        }
    }
}

impl Drop for LaserGate {
    /// Waits for the gate thread to switch the laser off.
    fn drop(&mut self) {
        drop(self.tx.take());
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn run(mut pin: Box<dyn Pin>, rx: Receiver<Batch>, watchdog: Duration) {
    let mut on = false;
    let set = |pin: &mut Box<dyn Pin>, v: bool, on: &mut bool| {
        if let Err(e) = pin.set(v) {
            eprintln!("laser pin: {e:#}");
        }
        *on = v;
    };
    set(&mut pin, false, &mut on);
    let mut deadline: Option<Instant> = None;
    loop {
        let msg = match deadline {
            Some(d) if on => rx.recv_timeout(d.saturating_duration_since(Instant::now())),
            _ => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match msg {
            Ok(batch) => {
                if batch.initial != on {
                    sleep_until(batch.start);
                    set(&mut pin, batch.initial, &mut on);
                }
                for (at, v) in batch.events {
                    sleep_until(at);
                    set(&mut pin, v, &mut on);
                }
                deadline = Some(batch.valid_until + watchdog);
            }
            Err(RecvTimeoutError::Timeout) => {
                set(&mut pin, false, &mut on);
                eprintln!("laser watchdog: output stalled for {watchdog:?}, laser off");
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    set(&mut pin, false, &mut on);
}

#[cfg(feature = "gpio")]
struct GpioPin {
    req: gpiocdev::Request,
    offset: u32,
    active_low: bool,
}

#[cfg(feature = "gpio")]
impl GpioPin {
    fn open(cfg: &LaserPinConfig) -> Result<Self> {
        use anyhow::Context;
        use gpiocdev::line::Value;

        // Raspberry Pi kernels name lines "GPIO<n>", which finds the right chip on Pi 4 and Pi 5.
        let name = format!("GPIO{}", cfg.gpio);
        let line = gpiocdev::find_named_line(&name)
            .with_context(|| format!("no GPIO line named {name} (not a Raspberry Pi, or no access to /dev/gpiochip*)"))?;
        let off = if cfg.active_low { Value::Active } else { Value::Inactive };
        let req = gpiocdev::Request::builder()
            .with_found_line(&line)
            .with_consumer("hrv-laser")
            .as_output(off)
            .request()
            .with_context(|| format!("requesting {name} (in use, or user not in the gpio group?)"))?;
        Ok(Self { req, offset: line.info.offset, active_low: cfg.active_low })
    }
}

#[cfg(feature = "gpio")]
impl Pin for GpioPin {
    fn set(&mut self, on: bool) -> Result<()> {
        use gpiocdev::line::Value;
        let high = on != self.active_low;
        self.req.set_value(self.offset, if high { Value::Active } else { Value::Inactive })?;
        Ok(())
    }
}

#[cfg(feature = "gpio")]
impl Drop for GpioPin {
    fn drop(&mut self) {
        let _ = self.set(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    type Log = Arc<Mutex<Vec<(Instant, bool)>>>;

    struct FakePin(Log);

    impl Pin for FakePin {
        fn set(&mut self, on: bool) -> Result<()> {
            self.0.lock().unwrap().push((Instant::now(), on));
            Ok(())
        }
    }

    fn gate(watchdog_ms: u64) -> (LaserGate, Log) {
        let log = Log::default();
        let cfg = LaserPinConfig { gpio: 0, active_low: false, shift_us: 0, watchdog_ms };
        (LaserGate::spawn(Box::new(FakePin(log.clone())), &cfg).unwrap(), log)
    }

    fn pts(states: &[bool]) -> Vec<DacPoint> {
        states.iter().map(|&on| DacPoint { x: 0, y: 0, i: if on { 255 } else { 0 }, aux: [0; 4] }).collect()
    }

    fn states(log: &Log) -> Vec<bool> {
        log.lock().unwrap().iter().map(|e| e.1).collect()
    }

    #[test]
    fn switches_at_scheduled_times_and_ends_off() {
        let (mut g, log) = gate(1000);
        let start = Instant::now() + Duration::from_millis(5);
        let period = Duration::from_millis(2);
        g.schedule(&pts(&[false, true, true, false, true]), start, period);
        drop(g);
        let log = log.lock().unwrap();
        let s: Vec<bool> = log.iter().map(|e| e.1).collect();
        // Initial off, on at point 1, off at 3, on at 4, off on drop.
        assert_eq!(s, [false, true, false, true, false]);
        for (k, expected) in [(1, 1u32), (2, 3), (3, 4)] {
            let at = log[k].0;
            assert!(at >= start + period * expected, "event {k} early");
            assert!(at < start + period * expected + Duration::from_millis(2), "event {k} late");
        }
    }

    #[test]
    fn shift_moves_switching_and_is_live_adjustable() {
        let (mut g, log) = gate(1000);
        let period = Duration::from_millis(1);
        g.shift_handle().store(-3000, Ordering::Relaxed);
        let start = Instant::now() + Duration::from_millis(10);
        // Off for 4 points, then on: unshifted at start+4ms, shifted 3 ms earlier.
        g.schedule(&pts(&[false, false, false, false, true]), start, period);
        drop(g);
        let on_at = log.lock().unwrap()[1].0;
        assert!(on_at >= start + Duration::from_millis(1) && on_at < start + Duration::from_millis(2));
    }

    #[test]
    fn watchdog_turns_laser_off_when_output_stops() {
        let (mut g, log) = gate(10);
        g.schedule(&pts(&[true, true]), Instant::now(), Duration::from_micros(50));
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(states(&log), [false, true, false]);
        drop(g);
    }

    #[test]
    fn recovers_after_watchdog_when_output_resumes() {
        let (mut g, log) = gate(10);
        g.schedule(&pts(&[true]), Instant::now(), Duration::from_micros(50));
        std::thread::sleep(Duration::from_millis(40));
        // Still "on" from the scheduler's point of view: no transition, but must re-enable.
        g.schedule(&pts(&[true]), Instant::now(), Duration::from_micros(50));
        std::thread::sleep(Duration::from_millis(5));
        assert_eq!(states(&log), [false, true, false, true]);
        drop(g);
    }
}
