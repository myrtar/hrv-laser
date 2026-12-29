//! Ties it together: applies commands, lets the program pick what's on, optimizes its
//! drawings into frames and hands those to the output thread.

use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;

use crate::beacon::{self, Beacon};
use crate::calibration::Calibration;
use crate::config::Config;
use crate::control::{Axis, CalOp, Command};
use crate::geom::Drawing;
use crate::optimizer;
use crate::output::Streamer;
use crate::program::{NowPlaying, Program};
use crate::setup::keyboard::Hold;
use crate::setup::{Key, Setup};
use crate::show::{Event, ShowStore};

pub struct Engine {
    streamer: Streamer,
    cfg: Config,
    program: Program,
    /// Live calibration; starts from `cfg.calibration`, changed by commands.
    cal: Calibration,
    tick: Duration,
    /// Last drawing sent, so unchanged frames aren't re-optimized and re-sent.
    last: Option<Drawing>,
    /// Size the last frame was drawn at; a change re-renders static content too.
    last_scale: f32,
    /// How smoothed the last frame was drawn (`optimizer::SMOOTHEST`); likewise.
    last_smoothing: f32,
    frame_points: usize,
    dirty: bool,
    now_playing: Arc<Mutex<NowPlaying>>,
    store: Arc<ShowStore>,
    /// Output progress: points sent so far, and when that last moved.
    sent: (u64, Instant),
    /// Whether the output was last seen stalled, so it's reported once each way.
    stalled: bool,
    /// Setup mode: a keyboard on the host has the laser, and the show waits.
    setup: Option<Setup>,
    /// The show revision the signals were last taken from, and what they were.
    signals_from: u64,
    signals: Option<crate::signals::Signals>,
    /// The events with a beacon, as of `signals_from`.
    beacon_events: Vec<Event>,
    /// The beacons on the spare channels now, each with its event and when it began
    /// (`Streamer::clock`).
    beacons: Vec<Sending>,
    /// A blackout has every spare channel off.
    halted: bool,
    /// When the signals last began (`Streamer::clock`): at the start, or as a blackout ended.
    signals_start: f64,
    /// What setup mode joins networks with. A field so a test can hand it a fake radio
    /// instead of the host's NetworkManager.
    wifi: Arc<dyn crate::setup::wifi::Wifi>,
    /// Tells the keyboard watcher whether setup still wants the keys to itself.
    hold: Hold,
}

/// A beacon on its channel.
#[derive(Clone, Debug, PartialEq)]
struct Sending {
    event: String,
    beacon: Beacon,
    timing: beacon::Timing,
    start: f64,
}

/// The output thread waits on the DAC for at most about a frame (25 ms on the Helios);
/// no points going out for this long means it's stuck, so the show freezes.
const STALL: Duration = Duration::from_millis(150);

/// The calibration a start (or revert) uses: the one saved with the show if there is
/// one, otherwise the config file's.
pub fn stored_calibration(cfg: &Config, store: &ShowStore) -> (Calibration, &'static str) {
    let show = store.read();
    let (mut cal, source) = match show.settings.saved_calibration(cfg.output.backend).cloned() {
        Some(c) => (c, "show"),
        None => (cfg.calibration.clone(), "config"),
    };
    // Show size and rest kept outside the calibration apply until the calibration is saved.
    if let Some(size) = show.settings.scale {
        cal.size = size;
    }
    if let Some(rest) = show.settings.rest_percent {
        cal.rest_percent = rest;
    }
    (cal.sanitized(), source)
}

impl Engine {
    pub fn new(streamer: Streamer, cfg: Config, store: Arc<ShowStore>, now_playing: Arc<Mutex<NowPlaying>>, hold: Hold) -> Self {
        let (cal, source) = stored_calibration(&cfg, &store);
        streamer.set_calibration(&cal);
        if source == "show" {
            eprintln!("calibration: saved with the show (overrides [calibration] in the config; `cal forget` to use the config's)");
        }
        let mut program = Program::new(store.clone(), cfg.clone());
        program.follow(&cal);
        let engine = Self {
            streamer,
            program,
            store,
            cal,
            tick: Duration::from_secs_f32(1.0 / cfg.output.fps),
            cfg,
            last: None,
            last_scale: 1.0,
            last_smoothing: optimizer::SMOOTHEST,
            frame_points: 0,
            dirty: true,
            now_playing,
            sent: (0, Instant::now()),
            stalled: false,
            setup: None,
            signals_from: 0,
            signals: None,
            beacon_events: Vec::new(),
            beacons: Vec::new(),
            halted: false,
            signals_start: 0.0,
            wifi: Arc::new(crate::setup::wifi::Nmcli),
            hold,
        };
        engine.apply_laser_shift();
        engine
    }

    pub fn run(mut self, commands: Receiver<Command>) -> Result<()> {
        let mut next_tick = Instant::now();
        loop {
            self.follow_signals(chrono::Utc::now().naive_utc());
            self.watch_output();
            self.render();
            self.publish();

            next_tick += self.tick;
            let now = Instant::now();
            if next_tick < now {
                next_tick = now;
            }
            match commands.recv_timeout(next_tick - now) {
                Ok(Command::Quit) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(cmd) => self.apply(cmd),
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
        self.streamer.stop()
    }

    fn apply(&mut self, cmd: Command) {
        let report = |r: Result<(), String>| {
            if let Err(e) = r {
                eprintln!("{e}");
            }
        };
        match cmd {
            Command::Take(content) => report(self.program.take(content)),
            Command::TakeWith(content, effects, scale, smoothing) => report(self.program.take_with(content, effects, scale, smoothing)),
            Command::Release => {
                self.program.release();
            }
            Command::Next => {
                self.program.next();
            }
            Command::Prev => {
                self.program.prev();
            }
            Command::Play(id) => report(self.program.play(&id)),
            Command::PlayGroup(group, slot) => report(self.program.play_group(&group, slot.as_deref())),
            Command::Hold(h) => self.program.set_hold(h),
            Command::Blackout(b) => self.program.set_blackout(b),
            Command::Rest(p) => {
                if self.program.set_rest_percent(p).map_err(|e| eprintln!("{e}")).is_ok() {
                    self.cal.rest_percent = p;
                }
            }
            Command::Size(percent) => {
                if self.program.set_scale(percent / 100.0).map_err(|e| eprintln!("{e}")).is_ok() {
                    self.cal.size = percent / 100.0;
                }
            }
            Command::Scale(x, y) => {
                self.cal.scale_x = x;
                self.cal.scale_y = y;
            }
            Command::Offset(x, y) => {
                self.cal.offset_x = x;
                self.cal.offset_y = y;
            }
            Command::Flip(Axis::X) => self.cal.flip_x = !self.cal.flip_x,
            Command::Flip(Axis::Y) => self.cal.flip_y = !self.cal.flip_y,
            Command::Swap => self.cal.swap_xy = !self.cal.swap_xy,
            Command::Rotate(deg) => {
                self.cal.set_rotation(deg);
            }
            Command::Zone(l, r, b, t) => {
                self.cal.set_zone(l, r, b, t);
                if self.cal.zoned() {
                    eprintln!(
                        "safety zone: x {:.2}..{:.2}, y {:.2}..{:.2} (`cal save` to keep it)",
                        self.cal.clip_left, self.cal.clip_right, self.cal.clip_bottom, self.cal.clip_top
                    );
                }
            }
            Command::Distort(which, value) => {
                let used = self.cal.set_distortion(which, value);
                if (used - value).abs() > 1e-6 {
                    eprintln!("{} limited to {used:.3}", which.name());
                }
            }
            Command::Calibration(op) => {
                report(self.calibration(op));
                self.program.follow(&self.cal);
            }
            Command::Shift(us) => {
                let max = crate::calibration::MAX_LASER_SHIFT_US;
                let us = us.clamp(-max, max);
                self.cal.laser_shift_us = Some(us);
                match self.streamer.laser_shift_step_us() {
                    Some(step) => eprintln!("laser shift {us} µs ≈ {} points (`cal save` to keep it)", (us as f64 / step).round()),
                    None => eprintln!("laser shift {us} µs (`cal save` to keep it)"),
                }
            }
            Command::Corner(points) => {
                self.cal.corner_points = points.map(|n| n.clamp(1, crate::calibration::MAX_CORNER_POINTS));
                match self.cal.corner_points {
                    Some(n) => eprintln!("sharp corners held {n} points (`cal save` to keep it)"),
                    None => eprintln!("sharp corners held {} points, from the config (`cal save` to keep it)", self.cfg.optimizer.corner_dwell),
                }
            }
            Command::SetupOpen => self.open_setup(),
            Command::SetupClose => self.close_setup(),
            Command::Key(key) => match &mut self.setup {
                Some(s) => {
                    if !s.key(key) {
                        self.close_setup();
                    }
                }
                // Once setup has been left, Esc asks for it back: a keyboard left plugged in
                // is still useful, without a knocked key taking the laser off the show.
                None if key == Key::Esc => self.open_setup(),
                None => {}
            },
            Command::Status => self.print_status(),
            Command::Quit => {}
        }
        // Any command may change what's drawn or how; re-render on the next tick.
        self.dirty = true;
        self.streamer.set_calibration(&self.cal);
        self.apply_laser_shift();
    }

    /// Puts the show's signals on the spare channels whenever the show changes, and events'
    /// beacons over them as they come due. A blackout turns every channel off; afterwards the
    /// signals and beacons come back from the beginning of their message.
    fn follow_signals(&mut self, now: chrono::NaiveDateTime) {
        let rev = self.store.revision();
        let mut new = None;
        if rev != self.signals_from {
            self.signals_from = rev;
            let show = self.store.read();
            self.beacon_events = show.events.iter().filter(|e| e.beacon.is_some()).cloned().collect();
            // Most show changes (scores, edits) leave the signals as they were.
            if self.signals.as_ref() != Some(&show.settings.signals) {
                new = Some(show.settings.signals.clone());
            }
        }
        let free = self.cfg.signal_channels();
        let clock = self.streamer.clock();
        // One that's already sending carries on where it is.
        let halt = self.program.blackout();
        let resumed = self.halted && !halt;
        if resumed {
            self.signals_start = clock;
        }
        let beacons: Vec<Sending> = beacon::active(&self.beacon_events, now, &free)
            .into_iter()
            .map(|(e, b)| match self.beacons.iter().find(|s| s.event == e.id && s.beacon == *b) {
                Some(s) if !resumed => s.clone(),
                _ => Sending { event: e.id.clone(), beacon: b.clone(), timing: b.timing(), start: clock },
            })
            .collect();
        let changed = beacons != self.beacons;
        if changed && !resumed {
            for s in &self.beacons {
                if !beacons.contains(s) {
                    eprintln!("beacon: {} off {}", s.event, crate::signals::CHANNELS[s.beacon.channel as usize]);
                }
            }
            for s in &beacons {
                if !self.beacons.contains(s) {
                    let held = if halt { " once the blackout ends" } else { "" };
                    eprintln!("beacon: {} on {}{held}: {:?}", s.event, crate::signals::CHANNELS[s.beacon.channel as usize], s.beacon.text);
                }
            }
        }
        self.beacons = beacons;
        if let Some(s) = &new {
            self.log_signals(s, &free);
        } else if !changed && halt == self.halted {
            return;
        }
        self.signals = new.or(self.signals.take());
        self.halted = halt;
        if halt {
            self.streamer.set_signals(&Default::default(), clock, &[], &free);
            return;
        }
        let on: Vec<(Beacon, f64)> = self.beacons.iter().map(|s| (s.beacon.clone(), s.start)).collect();
        self.streamer.set_signals(self.signals.as_ref().unwrap_or(&Default::default()), self.signals_start, &on, &free);
    }

    fn log_signals(&self, s: &crate::signals::Signals, free: &[usize]) {
        let used: Vec<&str> = crate::signals::CHANNELS.iter().zip(s.channels()).enumerate()
            .filter(|(i, (_, sig))| sig.is_some() && free.contains(i)).map(|(_, (n, _))| *n).collect();
        if !used.is_empty() || self.signals.is_some() {
            eprintln!("signals: {}", if used.is_empty() { "none".to_string() } else { format!("on {}", used.join(", ")) });
        }
    }

    /// The beacons being sent, and how far into its message each is at the DAC's output.
    fn beacon_status(&self) -> Vec<beacon::Status> {
        if self.beacons.is_empty() {
            return Vec::new();
        }
        let queued = self.streamer.stats().latency_us.load(std::sync::atomic::Ordering::Relaxed) as f64 / 1e6;
        let clock = self.streamer.clock() - queued;
        let show = self.store.read();
        self.beacons
            .iter()
            .map(|s| beacon::Status {
                event: s.event.clone(),
                event_name: show.event(&s.event).map_or_else(String::new, |e| e.name.clone()),
                channel: s.beacon.channel,
                name: show.settings.signal_names.get(crate::signals::CHANNELS[s.beacon.channel as usize]).cloned(),
                text: s.beacon.text.clone(),
                out: !self.stalled && !self.halted,
                blackout: self.halted,
                at: (clock - s.start).max(0.0) % s.timing.length,
                marks: s.timing.marks.clone(),
                unit: s.timing.unit,
                length: s.timing.length,
            })
            .collect()
    }

    /// Opens setup mode, which then owns the laser until it's finished or the keyboard goes.
    fn open_setup(&mut self) {
        if self.setup.is_none() {
            self.setup = Some(Setup::new(self.wifi.clone(), &self.cfg.text));
            self.hold.set(true);
            eprintln!("setup mode has the laser; the show is paused where it is");
        }
    }

    /// Gives the laser back to the show, and the keyboard back to the host, so whoever is
    /// standing at the Pi can still use its console.
    fn close_setup(&mut self) {
        self.setup = None;
        self.hold.set(false);
    }

    /// Freezes the show while the output isn't reaching the mirrors (the DAC stuck or
    /// being reconnected), and resumes it, from the same point, once it is again.
    fn watch_output(&mut self) {
        let stats = self.streamer.stats();
        let points = stats.points.load(std::sync::atomic::Ordering::Relaxed);
        if points != self.sent.0 {
            self.sent = (points, Instant::now());
        }
        let stuck = stats.dac_down.load(std::sync::atomic::Ordering::Relaxed) || self.sent.1.elapsed() > STALL;
        if stuck != self.stalled {
            self.stalled = stuck;
            if stuck {
                eprintln!("output stuck: show frozen until it's back");
            } else {
                eprintln!("output back: show resumed");
            }
        }
        // Setup mode holds the show in the same way the stall does, so whatever was on
        // comes back where it left off.
        let wait = stuck || self.setup.is_some();
        if wait != self.program.frozen() {
            self.program.set_frozen(wait);
        }
    }

    /// The calibration's laser timing, or the config's when it has none.
    fn apply_laser_shift(&self) {
        let config = self.cfg.laser_pin.as_ref().map_or(0, |p| p.shift_us);
        self.streamer.set_laser_shift(self.cal.laser_shift_us.unwrap_or(config));
    }

    fn render(&mut self) {
        if self.program.update() {
            self.dirty = true;
        }
        // Setup mode draws over everything, takes included: it's the only thing the person
        // standing at the keyboard can see. Only a blackout keeps it dark.
        if let Some(s) = &mut self.setup {
            if !s.poll() {
                self.close_setup();
                eprintln!("setup mode finished; the show has the laser back");
            } else {
                if s.take_changed() || self.last_smoothing != optimizer::SMOOTHEST {
                    self.last_smoothing = optimizer::SMOOTHEST;
                    self.dirty = true;
                }
                // At the show's size, so a laser tuned to a small patch of wall still puts
                // the setup screen where it can be read.
                let drawing = if self.program.blackout() { Drawing::default() } else { s.drawing().scaled(self.cal.size) };
                if !self.dirty && self.last.as_ref() == Some(&drawing) {
                    return;
                }
                self.submit(drawing);
                return;
            }
        }
        let drawing = match self.program.active() {
            Some((src, t, scale, smoothing)) => {
                if scale != self.last_scale || smoothing != self.last_smoothing {
                    self.last_scale = scale;
                    self.last_smoothing = smoothing;
                    self.dirty = true;
                }
                if src.is_static() && !self.dirty {
                    return;
                }
                src.drawing(t).scaled(scale)
            }
            None => Drawing::default(),
        };
        if !self.dirty && self.last.as_ref() == Some(&drawing) {
            return;
        }
        self.submit(drawing);
    }

    fn submit(&mut self, drawing: Drawing) {
        let frame = optimizer::optimize_for(&drawing, &self.cfg.optimizer.calibrated(&self.cal), self.cfg.output.pps, self.last_smoothing);
        self.frame_points = frame.len();
        self.streamer.submit(frame);
        self.last = Some(drawing);
        self.dirty = false;
    }

    fn calibration(&mut self, op: CalOp) -> Result<(), String> {
        let err = |e: anyhow::Error| format!("{e:#}");
        match op {
            CalOp::Print => eprintln!("{}", self.cal),
            CalOp::Save => {
                let (cal, backend) = (self.cal.clone(), self.cfg.output.backend);
                self.store.update(|s| { s.settings.save_calibration(backend, cal); Ok(()) }).map_err(err)?;
                eprintln!("calibration saved with the show (for the {} output)", backend.name());
            }
            CalOp::Revert => {
                self.cal = stored_calibration(&self.cfg, &self.store).0;
                eprintln!("calibration reverted");
            }
            CalOp::Forget => {
                let backend = self.cfg.output.backend;
                self.store.update(|s| { s.settings.forget_calibration(backend); Ok(()) }).map_err(err)?;
                self.cal = self.cfg.calibration.clone().sanitized();
                eprintln!("saved calibration removed; using the config file's");
            }
        }
        Ok(())
    }

    fn publish(&self) {
        let mut np = self.program.now_playing();
        np.pps = self.cfg.output.pps;
        np.frame_points = self.frame_points;
        let (stored, source) = stored_calibration(&self.cfg, &self.store);
        np.calibration_source = source;
        np.calibration_saved = stored == self.cal;
        np.calibration = self.cal.clone();
        np.laser_shift_us = Some(self.streamer.laser_shift());
        np.laser_shift_step_us = self.streamer.laser_shift_step_us();
        np.corner_points = self.cal.corner_points.map_or(self.cfg.optimizer.corner_dwell, usize::from);
        np.output = self.cfg.output.backend.name();
        let stats = self.streamer.stats();
        np.output_down = stats.dac_down.load(std::sync::atomic::Ordering::Relaxed);
        np.output_reconnects = stats.dac_reconnects.load(std::sync::atomic::Ordering::Relaxed);
        np.frozen = self.program.frozen();
        np.setup = self.setup.as_ref().map(Setup::status);
        np.beacons = self.beacon_status();
        *self.now_playing.lock().unwrap_or_else(|e| e.into_inner()) = np;
    }

    fn print_status(&self) {
        let np = self.program.now_playing();
        let stats = self.streamer.stats();
        let mode = if np.blackout {
            "BLACKOUT"
        } else if np.setup.is_some() {
            "SETUP"
        } else if np.take.is_some() {
            "TAKE"
        } else if np.resting.is_some() {
            "REST"
        } else if np.hold {
            "HOLD"
        } else if np.locked.is_some() {
            "GROUP"
        } else {
            "AUTO"
        };
        eprintln!(
            "{mode}: {} ({:.0}s{}) next: {}",
            np.label,
            np.elapsed,
            np.remaining.map_or(String::new(), |r| format!(", {r:.0}s left")),
            np.next.as_deref().unwrap_or("-"),
        );
        if let Some(what) = &np.setup {
            eprintln!("setup mode has the laser ({what}); the show is paused");
        }
        if !np.calibration_saved {
            eprintln!("calibration has unsaved changes (`cal save` to keep them)");
        }
        if stats.dac_down.load(std::sync::atomic::Ordering::Relaxed) {
            eprintln!("OUTPUT DOWN: the {} isn't responding; nothing reaches the mirrors", self.cfg.output.backend.name());
        }
        if self.program.frozen() && np.setup.is_none() {
            eprintln!("show frozen until the output is back");
        }
        let reconnects = stats.dac_reconnects.load(std::sync::atomic::Ordering::Relaxed);
        if reconnects > 0 {
            eprintln!("the output has dropped out and reconnected {reconnects} times");
        }
        for s in &self.beacons {
            eprintln!("beacon: {} {} {:?} on {}", s.event, if self.halted { "waits for the blackout to end, then sends" } else { "sending" }, s.beacon.text, crate::signals::CHANNELS[s.beacon.channel as usize]);
        }
        if np.rest_percent > 0.0 {
            eprintln!("resting {:.0}% of the time between items", np.rest_percent);
        }
        eprintln!(
            "frame {} points = {:.0} Hz at {} pps; points_out={} frame_swaps={} laser_shift={}µs",
            self.frame_points,
            self.cfg.output.pps as f32 / self.frame_points.max(1) as f32,
            self.cfg.output.pps,
            stats.points.load(std::sync::atomic::Ordering::Relaxed),
            stats.frame_swaps.load(std::sync::atomic::Ordering::Relaxed),
            self.streamer.laser_shift(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_uses_saved_calibration_over_config_and_falls_back() {
        let dir = std::env::temp_dir().join(format!("hrv-engine-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = ShowStore::open(&dir).unwrap();
        let mut cfg = Config::default();
        cfg.calibration.scale_x = 0.5;
        assert_eq!(stored_calibration(&cfg, &store), (cfg.calibration.clone(), "config"));

        let saved = Calibration { keystone_v: 0.1, swap_xy: true, ..Default::default() };
        store.update(|s| { s.settings.calibration = Some(saved.clone()); Ok(()) }).unwrap();
        drop(store);
        let reopened = ShowStore::open(&dir).unwrap();
        assert_eq!(stored_calibration(&cfg, &reopened), (saved, "show"), "survives a restart");

        // Out-of-range values saved by hand are clamped on load.
        reopened.update(|s| { s.settings.calibration = Some(Calibration { keystone_h: 3.0, ..Default::default() }); Ok(()) }).unwrap();
        assert_eq!(stored_calibration(&cfg, &reopened).0.keystone_h, crate::calibration::MAX_KEYSTONE);
        reopened.update(|s| { s.settings.calibration = Some(Calibration { size: 7.0, rest_percent: -3.0, ..Default::default() }); Ok(()) }).unwrap();
        let clamped = stored_calibration(&cfg, &reopened).0;
        assert_eq!((clamped.size, clamped.rest_percent), (1.0, 0.0));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn each_output_keeps_its_own_calibration_and_a_shared_one_stays_with_the_sound_card() {
        use crate::config::Backend;
        let dir = std::env::temp_dir().join(format!("hrv-engine-backends-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // A show with one calibration for every output, tuned on the headphone jack.
        std::fs::write(dir.join("show.json"), r#"{"settings":{"calibration":{"swap_xy":true,"scale_x":0.5}}}"#).unwrap();
        let store = ShowStore::open(&dir).unwrap();
        let cfg = |backend| Config { output: crate::config::OutputConfig { backend, ..Default::default() }, ..Default::default() };
        let (jack, helios) = (cfg(Backend::Audio), cfg(Backend::Helios));
        assert_eq!(stored_calibration(&jack, &store).0.scale_x, 0.5);
        assert_eq!(stored_calibration(&helios, &store), (Calibration::default(), "config"), "the jack's levels never reach the Helios");

        let tuned = Calibration { keystone_v: 0.1, ..Default::default() };
        store.update(|s| { s.settings.save_calibration(Backend::Helios, tuned.clone()); Ok(()) }).unwrap();
        assert_eq!(stored_calibration(&helios, &store), (tuned.clone(), "show"));
        assert_eq!(stored_calibration(&jack, &store).0.scale_x, 0.5, "falling back to the jack keeps its tuning");

        store.update(|s| { s.settings.forget_calibration(Backend::Audio); Ok(()) }).unwrap();
        assert_eq!(stored_calibration(&jack, &store).1, "config");
        assert_eq!(stored_calibration(&helios, &store), (tuned, "show"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn size_and_rest_outside_the_calibration_apply_until_it_is_saved() {
        let dir = std::env::temp_dir().join(format!("hrv-engine-legacy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("show.json"), r#"{"settings":{"scale":0.6,"rest_percent":20}}"#).unwrap();
        let store = ShowStore::open(&dir).unwrap();
        let mut cfg = Config::default();
        cfg.calibration.size = 0.9;
        let (cal, source) = stored_calibration(&cfg, &store);
        assert_eq!((cal.size, cal.rest_percent, source), (0.6, 20.0, "config"), "they win over the config's");

        // Saving folds them into the calibration and drops the separate copies.
        store.update(|s| { s.settings.save_calibration(cfg.output.backend, cal.clone()); Ok(()) }).unwrap();
        let json = std::fs::read_to_string(dir.join("show.json")).unwrap();
        assert!(json.contains(r#""size": 0.6"#) || json.contains(r#""size":0.6"#), "{json}");
        assert!(!json.contains(r#""scale""#), "{json}");
        assert_eq!(stored_calibration(&cfg, &store), (cal, "show"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_beacon_follows_its_event_and_stops_for_a_blackout() {
        let dir = std::env::temp_dir().join(format!("hrv-engine-beacon-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut cfg = Config::default();
        cfg.helios.channels = vec![crate::dac::helios::Channel::Green];
        let (mut e, now) = engine_with(&dir, cfg);
        let t = |s: &str| -> chrono::NaiveDateTime { format!("2027-08-06T{s}").parse().unwrap() };
        let set = |e: &Engine, beacon: &str| {
            let beacon = serde_json::from_str(beacon).unwrap();
            e.store.update(|s| {
                s.settings.signal_names = [("blue".to_string(), "IR fox on blue".to_string())].into();
                s.events = vec![Event { id: "foxhunt".into(), name: "FOX HUNT".into(), start: t("10:00:00"), end: t("12:00:00"), beacon }];
                Ok(())
            }).unwrap();
        };
        let sent = |e: &Engine| { e.publish(); now.lock().unwrap().beacons.clone() };
        set(&e, r#"{"channel":"blue","text":"MOE"}"#);
        e.follow_signals(t("09:59:59"));
        assert!(sent(&e).is_empty(), "not yet");

        e.follow_signals(t("10:00:00"));
        let b = sent(&e);
        assert_eq!((b[0].event_name.as_str(), b[0].name.as_deref(), b[0].text.as_str()), ("FOX HUNT", Some("IR fox on blue"), "MOE"));
        let start = e.beacons[0].start;
        e.store.update(|s| { s.items.clear(); Ok(()) }).unwrap();
        e.follow_signals(t("11:00:00"));
        assert_eq!(e.beacons[0].start, start, "an edit elsewhere doesn't start it over");
        e.apply(Command::Blackout(true));
        e.follow_signals(t("11:00:01"));
        assert!(!sent(&e)[0].out && sent(&e)[0].blackout, "due, but held by the blackout");
        std::thread::sleep(Duration::from_millis(20));
        e.apply(Command::Blackout(false));
        e.follow_signals(t("11:00:02"));
        assert!(sent(&e)[0].out && !sent(&e)[0].blackout, "and back when it's over");
        assert!(e.beacons[0].start > start, "from the beginning of its message");
        e.stalled = true;
        assert!(!sent(&e)[0].out, "output stuck: not claimed as going out");

        e.follow_signals(t("12:00:00"));
        assert!(sent(&e).is_empty(), "over with the event");
        set(&e, r#"{"channel":"blue","text":"MOE","when":"always"}"#);
        e.follow_signals(t("12:00:01"));
        assert_eq!(sent(&e).len(), 1, "always means after it too");
        set(&e, r#"{"channel":"green","text":"MOE","when":"always"}"#);
        e.follow_signals(t("12:00:02"));
        assert!(sent(&e).is_empty(), "never on the laser's own channel");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Lit in any of the last frames sent to a (pretend) Helios, by colour channel: red,
    /// green (the laser's), blue, intensity. Lets what was already under way go out first.
    fn lit(e: &mut Engine, helios: &Mutex<crate::dac::helios::tests::Fake>, now: &str) -> [bool; 4] {
        e.follow_signals(now.parse().unwrap());
        e.render();
        std::thread::sleep(Duration::from_millis(150));
        let from = helios.lock().unwrap().frames.len();
        std::thread::sleep(Duration::from_millis(250));
        let h = helios.lock().unwrap();
        assert!(h.frames.len() > from + 10, "frames still going out");
        let mut lit = [false; 4];
        for f in &h.frames[from..] {
            for point in f[..f.len() - 5].chunks(7) {
                (0..4).for_each(|c| lit[c] |= point[3 + c] > 0);
            }
        }
        lit
    }

    #[test]
    fn a_blackout_turns_every_colour_channel_off_until_the_operator_ends_it() {
        let dir = std::env::temp_dir().join(format!("hrv-engine-halt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut cfg = Config::default();
        cfg.helios.channels = vec![crate::dac::helios::Channel::Green];
        cfg.helios.frame_points = 100;
        let (helios, open) = crate::dac::helios::tests::fake();
        let dac = crate::dac::helios::HeliosDac::new(open, &cfg.helios, cfg.output.pps).unwrap();
        let (mut e, _) = engine_on(&dir, cfg, Box::new(dac));
        let (during, after) = ("2027-08-06T11:00:00", "2027-08-06T13:00:00");
        let beacon = |channel: &str, when: &str| {
            serde_json::from_str(&format!(r#"{{"channel":"{channel}","text":"T","wpm":60,"pause_seconds":0,"when":"{when}"}}"#)).unwrap()
        };
        let event = |id: &str, beacon| Event {
            id: id.into(), name: "E".into(), start: "2027-08-06T10:00:00".parse().unwrap(), end: "2027-08-06T12:00:00".parse().unwrap(), beacon,
        };
        e.store.update(|s| {
            // Steady, inverted data (on when idle), and an "always" beacon.
            s.settings.signals = serde_json::from_str(r#"{"red":{"mode":"on"},"intensity":{"mode":"data","text":"73","baud":1000,"invert":true}}"#)?;
            s.events = vec![event("always", beacon("blue", "always"))];
            Ok(())
        }).unwrap();
        assert_eq!(lit(&mut e, &helios, during), [true; 4], "all of them going");
        e.apply(Command::Blackout(true));
        assert_eq!(lit(&mut e, &helios, during), [false; 4], "all off");

        // Saves, events starting and ending, a take and setup mode all wait for it to end.
        e.store.update(|s| {
            s.settings.signals = serde_json::from_str(r#"{"red":{"mode":"pwm","hz":100,"duty":0.5},"intensity":{"mode":"on"}}"#)?;
            s.events.push(event("hunt", beacon("red", "during")));
            Ok(())
        }).unwrap();
        e.apply(Command::Take(crate::source::Content::text("HI")));
        assert_eq!(lit(&mut e, &helios, during), [false; 4], "after a save");
        assert_eq!(lit(&mut e, &helios, after), [false; 4], "after an event ends");
        struct NoRadio;
        impl crate::setup::wifi::Wifi for NoRadio {
            fn scan(&self) -> Result<Vec<crate::setup::wifi::Network>> { Ok(Vec::new()) }
            fn join(&self, _: &str, _: &str) -> Result<Option<String>> { Ok(None) }
        }
        e.wifi = Arc::new(NoRadio);
        e.apply(Command::SetupOpen);
        assert_eq!(lit(&mut e, &helios, after), [false; 4], "with a keyboard plugged in");
        e.apply(Command::SetupClose);

        // The Helios drops out and comes back.
        let before = helios.lock().unwrap().opens;
        helios.lock().unwrap().unplugged = true;
        std::thread::sleep(Duration::from_millis(300));
        helios.lock().unwrap().unplugged = false;
        let frames = helios.lock().unwrap().frames.len();
        let waited = Instant::now();
        while helios.lock().unwrap().frames.len() < frames + 5 {
            assert!(waited.elapsed() < Duration::from_secs(5), "it reconnects");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(helios.lock().unwrap().opens > before);
        let dark = |f: &Vec<u8>| f[..f.len() - 5].chunks(7).all(|p| p[3..7] == [0; 4]);
        assert!(helios.lock().unwrap().frames[frames..].iter().all(dark), "from the first frame after reconnecting");
        assert_eq!(lit(&mut e, &helios, after), [false; 4]);

        e.apply(Command::Blackout(false));
        assert_eq!(lit(&mut e, &helios, after), [true; 4], "and all back");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn morse_starts_from_the_beginning_after_a_blackout_and_gaps_in_the_show_leave_it_alone() {
        let dir = std::env::temp_dir().join(format!("hrv-engine-resume-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut cfg = Config::default();
        cfg.helios.channels = vec![crate::dac::helios::Channel::Green];
        let pps = cfg.output.pps as usize;
        let tape: crate::output::Recorded = Default::default();
        let (mut e, _) = engine_on(&dir, cfg, Box::new(crate::output::Tape::new(tape.clone(), pps as u32)));
        let now = "2027-08-06T11:00:00".parse().unwrap();
        e.store.update(|s| {
            // T at 12 WPM on both: a 0.3 s dah. Nothing in the playlist, so the laser is dark.
            s.items.clear();
            s.settings.signals = serde_json::from_str(r#"{"red":{"mode":"morse","text":"T","wpm":12}}"#)?;
            s.events[0].beacon = serde_json::from_str(r#"{"channel":"blue","text":"T","wpm":12,"pause_seconds":0,"when":"always"}"#)?;
            Ok(())
        }).unwrap();
        e.follow_signals(now);
        e.render();
        std::thread::sleep(Duration::from_millis(100));
        assert!(!e.halted && tape.lock().unwrap().iter().any(|p| p.aux[2] > 0), "an idle laser isn't a blackout");
        e.apply(Command::Blackout(true));
        e.follow_signals(now);
        // Resumed where the message would have been in its pause, had it gone on.
        std::thread::sleep(Duration::from_millis(400));
        let from = tape.lock().unwrap().len();
        e.apply(Command::Blackout(false));
        e.follow_signals(now);
        std::thread::sleep(Duration::from_millis(500));
        let points = tape.lock().unwrap();
        for c in [0, 2] {
            let first = points[from..].iter().position(|p| p.aux[c] > 0).expect("it comes back");
            let dah = points[from + first..].iter().take_while(|p| p.aux[c] > 0).count();
            assert!(first < pps / 20, "channel {c}: at once, not {first} points later");
            assert!(dah.abs_diff(pps * 3 / 10) < pps / 50, "channel {c}: the whole first dah, {dah} points");
        }
        drop(points);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A show on the sim output, as the engine drives it.
    fn engine(dir: &std::path::Path) -> (Engine, Arc<Mutex<NowPlaying>>) {
        engine_with(dir, Config::default())
    }

    fn engine_with(dir: &std::path::Path, cfg: Config) -> (Engine, Arc<Mutex<NowPlaying>>) {
        let dac = Box::new(crate::dac::SimDac::new(cfg.output.pps, cfg.output.bits));
        engine_on(dir, cfg, dac)
    }

    fn engine_on(dir: &std::path::Path, cfg: Config, dac: Box<dyn crate::dac::Dac>) -> (Engine, Arc<Mutex<NowPlaying>>) {
        let store = ShowStore::open(dir).unwrap();
        let o = &cfg.output;
        let streamer = crate::output::Streamer::spawn(
            dac,
            None,
            None,
            cfg.optimizer.clone(),
            cfg.laser.clone(),
            o.pps,
            o.chunk,
        )
        .unwrap();
        let now = Arc::new(Mutex::new(NowPlaying::default()));
        (Engine::new(streamer, cfg, store, now.clone(), Hold::default()), now)
    }

    #[test]
    fn setup_mode_takes_the_laser_pauses_the_show_and_gives_both_back() {
        use crate::setup::wifi::{Network, Wifi};
        use crate::setup::Key;

        struct Fake;
        impl Wifi for Fake {
            fn scan(&self) -> Result<Vec<Network>> {
                Ok(vec![Network { ssid: "clubhouse".into(), signal: 70, security: "WPA2".into(), in_use: false }])
            }
            fn join(&self, _: &str, _: &str) -> Result<Option<String>> {
                Ok(Some("192.168.1.42".into()))
            }
        }

        let dir = std::env::temp_dir().join(format!("hrv-engine-setup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (mut e, now) = engine(&dir);
        e.wifi = Arc::new(Fake);
        e.render();
        let playing = e.last.clone();
        assert!(!e.program.frozen(), "the show is running");

        // A keyboard appearing takes the laser and holds the show where it is.
        e.apply(Command::SetupOpen);
        e.watch_output();
        assert!(e.program.frozen(), "the show waits while setup has the laser");
        for _ in 0..200 {
            e.render();
            if e.setup.as_ref().is_some_and(|s| s.status().starts_with("picking")) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        e.publish();
        let np = now.lock().unwrap().clone();
        assert_eq!(np.setup.as_deref(), Some("picking a network (1 of 1)"), "and says so to the web UI");
        assert_ne!(e.last, playing, "the laser is drawing the setup screen, not the show");
        assert!(e.last.as_ref().is_some_and(|d| !d.paths.is_empty()));
        // Drawn at the show's size, so it lands on the same patch of wall the show uses.
        e.apply(Command::Size(50.0));
        e.render();
        let half = e.last.clone().unwrap();
        let widest = |d: &Drawing| d.paths.iter().flat_map(|p| &p.points).fold(0.0f32, |w, p| w.max(p.x.abs()));
        e.apply(Command::Size(100.0));
        e.render();
        assert!(widest(&half) < widest(e.last.as_ref().unwrap()) * 0.6, "the setup screen follows the show size");

        // Esc at the picker hands it back, and the show starts moving again.
        e.apply(Command::Key(Key::Esc));
        assert!(e.setup.is_none());
        e.watch_output();
        assert!(!e.program.frozen(), "the show carries on from where it was");
        e.render();
        e.publish();
        assert!(now.lock().unwrap().setup.is_none());

        // With no keyboard attached, Esc asks for setup back.
        e.apply(Command::Key(Key::Esc));
        assert!(e.setup.is_some());
        e.apply(Command::SetupClose);
        assert!(e.setup.is_none(), "unplugging the keyboard ends it");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
