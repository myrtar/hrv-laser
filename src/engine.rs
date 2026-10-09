//! Ties it together: applies commands, asks the active source for drawings,
//! optimizes them into frames and hands those to the output thread.

use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use anyhow::Result;

use crate::calibration::Calibration;
use crate::config::Config;
use crate::control::{Axis, Command};
use crate::optimizer;
use crate::output::Streamer;
use crate::source::Source;

pub struct Engine {
    streamer: Streamer,
    cfg: Config,
    /// Live calibration; starts from `cfg.calibration`, changed by commands.
    cal: Calibration,
    tick: Duration,
    source: Option<Box<dyn Source>>,
    activated: Instant,
    dirty: bool,
}

impl Engine {
    pub fn new(streamer: Streamer, cfg: Config) -> Self {
        Self {
            streamer,
            cal: cfg.calibration.clone(),
            tick: Duration::from_secs_f32(1.0 / cfg.output.fps),
            cfg,
            source: None,
            activated: Instant::now(),
            dirty: true,
        }
    }

    pub fn set_source(&mut self, source: Option<Box<dyn Source>>) {
        self.source = source;
        self.activated = Instant::now();
        self.dirty = true;
    }

    pub fn run(mut self, commands: Receiver<Command>) -> Result<()> {
        let mut next_tick = Instant::now();
        loop {
            self.render();

            let animated = self.source.as_ref().is_some_and(|s| !s.is_static());
            let timeout = if animated {
                next_tick += self.tick;
                next_tick.saturating_duration_since(Instant::now())
            } else {
                Duration::from_secs(3600)
            };
            match commands.recv_timeout(timeout) {
                Ok(Command::Quit) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(cmd) => self.apply(cmd),
                Err(RecvTimeoutError::Timeout) => {}
            }
            if !animated {
                next_tick = Instant::now();
            }
        }
        self.streamer.stop()
    }

    fn apply(&mut self, cmd: Command) {
        match cmd {
            Command::Show(spec) => match spec.build(&self.cfg) {
                Ok(src) => self.set_source(Some(src)),
                Err(e) => eprintln!("{e:#}"),
            },
            Command::Blank => self.set_source(None),
            Command::Scale(x, y) => {
                self.cal.scale_x = x;
                self.cal.scale_y = y;
                self.dirty = true;
            }
            Command::Offset(x, y) => {
                self.cal.offset_x = x;
                self.cal.offset_y = y;
                self.dirty = true;
            }
            Command::Flip(Axis::X) => {
                self.cal.flip_x = !self.cal.flip_x;
                self.dirty = true;
            }
            Command::Flip(Axis::Y) => {
                self.cal.flip_y = !self.cal.flip_y;
                self.dirty = true;
            }
            Command::Swap => {
                self.cal.swap_xy = !self.cal.swap_xy;
                self.dirty = true;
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
    }

    fn render(&mut self) {
        let mut frame = match &mut self.source {
            Some(s) if self.dirty || !s.is_static() => {
                optimizer::optimize(&s.drawing(self.activated.elapsed()), &self.cfg.optimizer)
            }
            None if self.dirty => optimizer::blank_frame(&self.cfg.optimizer),
            _ => return,
        };
        self.dirty = false;
        self.cal.apply_frame(&mut frame);
        self.streamer.submit(frame);
    }

    fn print_status(&self) {
        let stats = self.streamer.stats();
        let name = self.source.as_ref().map_or("blank".to_string(), |s| s.name());
        eprintln!(
            "source={name} pps={} points_out={} frame_swaps={} dac_latency={:.1}ms laser_shift={}",
            self.cfg.output.pps,
            stats.points.load(Ordering::Relaxed),
            stats.frame_swaps.load(Ordering::Relaxed),
            stats.latency_us.load(Ordering::Relaxed) as f64 / 1000.0,
            self.streamer.laser_shift().map_or("none".into(), |s| format!("{s}µs")),
        );
    }
}
