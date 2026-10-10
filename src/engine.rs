//! Ties it together: applies commands, lets the program pick what's on, optimizes its
//! drawings into frames and hands those to the output thread.

use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;

use crate::calibration::Calibration;
use crate::config::Config;
use crate::control::{Axis, Command};
use crate::geom::Drawing;
use crate::optimizer;
use crate::output::Streamer;
use crate::program::{NowPlaying, Program};
use crate::show::ShowStore;

pub struct Engine {
    streamer: Streamer,
    cfg: Config,
    program: Program,
    /// Live calibration; starts from `cfg.calibration`, changed by commands.
    cal: Calibration,
    tick: Duration,
    /// Last drawing sent, so unchanged frames aren't re-optimized and re-sent.
    last: Option<Drawing>,
    frame_points: usize,
    dirty: bool,
    now_playing: Arc<Mutex<NowPlaying>>,
}

impl Engine {
    pub fn new(streamer: Streamer, cfg: Config, store: Arc<ShowStore>, now_playing: Arc<Mutex<NowPlaying>>) -> Self {
        Self {
            streamer,
            program: Program::new(store, cfg.clone()),
            cal: cfg.calibration.clone().sanitized(),
            tick: Duration::from_secs_f32(1.0 / cfg.output.fps),
            cfg,
            last: None,
            frame_points: 0,
            dirty: true,
            now_playing,
        }
    }

    pub fn run(mut self, commands: Receiver<Command>) -> Result<()> {
        let mut next_tick = Instant::now();
        loop {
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
            Command::Hold(h) => self.program.set_hold(h),
            Command::Blackout(b) => self.program.set_blackout(b),
            Command::Rest(p) => report(self.program.set_rest_percent(p)),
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
            Command::Distort(which, value) => {
                let used = self.cal.set_distortion(which, value);
                if (used - value).abs() > 1e-6 {
                    eprintln!("{} limited to {used:.3}", which.name());
                }
            }
            Command::Calibration => eprintln!("{}", self.cal),
            Command::Shift(us) => {
                if self.streamer.set_laser_shift(us) {
                    eprintln!("laser shift {us} µs (put shift_us = {us} under [laser_pin] to keep it)");
                } else {
                    eprintln!("no laser pin configured ([laser_pin] in the config)");
                }
            }
            Command::Status => self.print_status(),
            Command::Quit => {}
        }
        // Any command may change what's drawn or how; re-render on the next tick.
        self.dirty = true;
    }

    fn render(&mut self) {
        if self.program.update() {
            self.dirty = true;
        }
        let drawing = match self.program.active() {
            Some((src, t)) => {
                if src.is_static() && !self.dirty {
                    return;
                }
                src.drawing(t)
            }
            None => Drawing::default(),
        };
        if !self.dirty && self.last.as_ref() == Some(&drawing) {
            return;
        }
        let mut frame = optimizer::optimize(&drawing, &self.cfg.optimizer);
        self.cal.apply_frame(&mut frame);
        self.frame_points = frame.len();
        self.streamer.submit(frame);
        self.last = Some(drawing);
        self.dirty = false;
    }

    fn publish(&self) {
        let mut np = self.program.now_playing();
        np.pps = self.cfg.output.pps;
        np.frame_points = self.frame_points;
        np.calibration = self.cal.clone();
        *self.now_playing.lock().unwrap_or_else(|e| e.into_inner()) = np;
    }

    fn print_status(&self) {
        let np = self.program.now_playing();
        let stats = self.streamer.stats();
        let mode = if np.blackout {
            "BLACKOUT"
        } else if np.take.is_some() {
            "TAKE"
        } else if np.resting.is_some() {
            "REST"
        } else if np.hold {
            "HOLD"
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
        if np.rest_percent > 0.0 {
            eprintln!("resting {:.0}% of the time between items", np.rest_percent);
        }
        eprintln!(
            "frame {} points = {:.0} Hz at {} pps; points_out={} frame_swaps={} laser_shift={}",
            self.frame_points,
            self.cfg.output.pps as f32 / self.frame_points.max(1) as f32,
            self.cfg.output.pps,
            stats.points.load(std::sync::atomic::Ordering::Relaxed),
            stats.frame_swaps.load(std::sync::atomic::Ordering::Relaxed),
            self.streamer.laser_shift().map_or("none".into(), |s| format!("{s}µs")),
        );
    }
}
