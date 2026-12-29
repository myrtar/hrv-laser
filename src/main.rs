//! HRV Laser: drives a galvo laser projector for the club's booth. Content (text, SVG
//! drawings, animations, live countdowns and scoreboards) is planned into point paths
//! (`optimizer`), calibrated to the wall and sent to a DAC (`output`, `dac`); a playlist
//! (`program`, `show`) decides what's on, and the web panel (`web`) is how the DJ runs it.

mod beacon;
mod calibration;
mod config;
mod control;
mod dac;
mod engine;
mod feed;
mod fetch;
mod font;
mod frame;
mod gate;
mod geom;
mod health;
mod laser;
mod net;
mod optimizer;
mod output;
mod power;
mod preview;
mod program;
mod scope;
mod sdr;
mod setup;
mod show;
mod signals;
mod source;
mod web;

use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use clap::{Parser, Subcommand};

use config::{Backend, Config};
use control::Command;
use dac::{Dac, SimDac};
use engine::Engine;
use output::Streamer;
use show::ShowStore;
use source::Content;

#[derive(Parser)]
#[command(about = "Laser galvanometer controller")]
struct Cli {
    #[arg(long, default_value = "laser.toml")]
    config: PathBuf,
    /// Override output.pps
    #[arg(long)]
    pps: Option<u32>,
    /// Override output.bits
    #[arg(long)]
    bits: Option<u8>,
    /// Override output.backend (sim | audio | helios)
    #[arg(long)]
    backend: Option<Backend>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Drive the output, reading commands from stdin. Optionally start with content,
    /// e.g. `run pattern circle`, `run svg drawing.svg`, `run marquee HELLO`.
    Run {
        /// Don't start the web UI (the show still plays from show.json).
        #[arg(long)]
        no_web: bool,
        #[arg(trailing_var_arg = true)]
        content: Vec<String>,
    },
    /// Render one optimized frame to an SVG file and print its stats,
    /// e.g. `preview svg drawing.svg`, `preview --t 2 marquee HELLO`.
    Preview {
        #[arg(long, default_value = "preview.svg")]
        out: PathBuf,
        /// Time into the animation, seconds.
        #[arg(long, default_value_t = 0.0)]
        t: f32,
        #[arg(required = true, trailing_var_arg = true)]
        content: Vec<String>,
    },
    /// List Helios DACs on USB with their names and firmware: checks it's plugged in and
    /// this user may open it, without starting the show.
    Helios,
}

/// Which build this is: set by `scripts/pi-deploy.sh` (git commit and time), else the
/// crate version. Shown at startup and in the web UI, so a stale process is obvious.
pub const BUILD: &str = match option_env!("HRV_BUILD") {
    Some(b) => b,
    None => env!("CARGO_PKG_VERSION"),
};

fn main() -> Result<()> {
    let cli = Cli::parse();
    let mut cfg = Config::load(&cli.config)?;
    if let Some(pps) = cli.pps {
        cfg.output.pps = pps;
    }
    if let Some(bits) = cli.bits {
        cfg.output.bits = bits;
    }
    if let Some(backend) = cli.backend {
        cfg.output.backend = backend;
    }
    cfg.validate()?;
    font::set_text_font(cfg.text.font);

    match cli.cmd {
        Cmd::Run { no_web, content } => {
            let initial = (!content.is_empty()).then(|| content_spec(&content)).transpose()?;
            run(cfg, initial, no_web)
        }
        Cmd::Preview { content, out, t } => preview(cfg, &content_spec(&content)?, &out, t),
        Cmd::Helios => helios_list(),
    }
}

/// Parses CLI words with the same grammar as interactive commands.
fn content_spec(words: &[String]) -> Result<Content> {
    match Command::parse(&words.join(" "))? {
        Command::Take(content) => Ok(content),
        _ => anyhow::bail!(
            "expected content: pattern <name> | anim <name> | svg <file> | trace <file> | text <words> | marquee <words> \
             | cw <words> | pings <file> | ild <file> | countdown <event> | board <id> | leaders <id>"
        ),
    }
}

#[cfg(feature = "helios")]
fn helios_list() -> Result<()> {
    let found = dac::helios::list()?;
    if found.is_empty() {
        anyhow::bail!("no Helios DAC on USB (`lsusb` should show 1209:e500 when it's plugged in)");
    }
    let several = found.len() > 1;
    for (number, place, info) in found {
        let n = if several { format!("{number}. ") } else { String::new() };
        match info {
            Ok(i) => println!("{n}{place}: {:?}, firmware {}", i.name, i.firmware),
            Err(e) => println!("{n}{place}: can't open it: {e:#}"),
        }
    }
    if several {
        println!("numbered by USB port: each keeps its number while it stays in the same socket. Pick one with [helios] number = N");
    }
    Ok(())
}

#[cfg(not(feature = "helios"))]
fn helios_list() -> Result<()> {
    anyhow::bail!("built without Helios support (enable the `helios` feature)")
}

fn run(cfg: Config, initial: Option<Content>, no_web: bool) -> Result<()> {
    let store = ShowStore::open(&cfg.web.data_dir)?;
    let o = &cfg.output;
    let dac: Box<dyn Dac> = match o.backend {
        Backend::Sim => Box::new(SimDac::new(o.pps, o.bits)),
        #[cfg(feature = "alsa")]
        Backend::Audio => Box::new(dac::AudioDac::open(&cfg.audio, o.pps)?),
        #[cfg(not(feature = "alsa"))]
        Backend::Audio => anyhow::bail!("built without audio support (enable the `alsa` feature)"),
        #[cfg(feature = "helios")]
        Backend::Helios => {
            let dac = dac::helios::HeliosDac::new(dac::helios::opener(cfg.helios.name.clone(), cfg.helios.number), &cfg.helios, o.pps)?;
            let info = dac.info();
            eprintln!("helios: {}{:?}, firmware {}, {} points a frame, at USB {}", info.numbered(), info.name, info.firmware, cfg.helios.frame_points, info.place);
            if info.of > 1 && cfg.helios.number == 0 && cfg.helios.name.is_empty() {
                eprintln!("helios: {} plugged in, using the first; pick one with [helios] number (`hrv-laser helios` lists them)", info.of);
            }
            Box::new(dac)
        }
        #[cfg(not(feature = "helios"))]
        Backend::Helios => anyhow::bail!("built without Helios support (enable the `helios` feature)"),
    };
    let gate = match &cfg.laser_pin {
        None => None,
        #[cfg(feature = "gpio")]
        Some(pin) => Some(gate::LaserGate::open_gpio(pin)?),
        #[cfg(not(feature = "gpio"))]
        Some(_) => anyhow::bail!("built without GPIO support (enable the `gpio` feature)"),
    };
    eprintln!("hrv-laser build {BUILD}");
    eprintln!("output: {} dac, {}-bit, {} pps, laser {:?}", dac.name(), dac.bits(), o.pps, cfg.laser);
    if let Some(pin) = &cfg.laser_pin {
        eprintln!("laser pin: GPIO{}, shift {} µs, watchdog {} ms", pin.gpio, pin.shift_us, pin.watchdog_ms);
    }
    eprintln!("{}", Command::HELP);

    let keyboard_hold = setup::keyboard::Hold::default();
    let scope = Arc::new(scope::Scope::default());
    let streamer = Streamer::spawn(dac, gate, Some(scope.clone()), cfg.optimizer.clone(), cfg.laser.clone(), o.pps, o.chunk)?;
    let (tx, rx) = mpsc::channel();
    let now_playing = Arc::new(Mutex::new(program::NowPlaying::default()));
    // The host's power and temperature, read by the panel and the self-check slide alike.
    let power_report = power::spawn();
    health::start(power_report.clone(), cfg.web.data_dir.clone());
    fetch::start(store.clone());
    if cfg.sdr.enabled {
        sdr::start(cfg.sdr.clone(), store.clone());
    }
    let web_on = cfg.web.enabled && !no_web;
    if web_on {
        let app = web::App {
            store: store.clone(),
            commands: tx.clone(),
            now: now_playing.clone(),
            scope,
            cfg: Arc::new(cfg.clone()),
            sessions: Default::default(),
            power: power_report,
            password: Arc::new(web::Password::load(cfg.web.data_dir.clone(), &cfg.web.password)),
        };
        let open = !app.password.is_set();
        let addr = web::spawn(app, &cfg.web.bind, &cfg.web.portal_bind)?;
        eprintln!(
            "web UI on http://{addr}{}",
            if open { " (no password set: anyone on the network can drive the laser; set one on the Setup tab)" } else { "" }
        );
    }
    // Ctrl-C, kill, or a dropped SSH session: shut down cleanly so the laser goes off.
    // A second signal exits immediately.
    let sig_tx = tx.clone();
    let signalled = std::sync::atomic::AtomicBool::new(false);
    ctrlc::set_handler(move || {
        if signalled.swap(true, std::sync::atomic::Ordering::SeqCst) {
            eprintln!("forced exit; laser pin state not guaranteed");
            std::process::exit(130);
        }
        eprintln!("signal received, shutting down");
        let _ = sig_tx.send(Command::Quit);
    })?;
    if let Some(content) = initial {
        tx.send(Command::Take(content))?;
    }
    if cfg.setup.enabled {
        // No screen on the Pi: a keyboard plugged in turns the laser into one.
        setup::keyboard::spawn(tx.clone(), keyboard_hold.clone())?;
        eprintln!("setup mode: plug a USB keyboard into this host to join a Wi-Fi network");
    }
    control::spawn_stdin(tx, web_on)?;
    Engine::new(streamer, cfg, store, now_playing, keyboard_hold).run(rx)
}

fn preview(cfg: Config, content: &Content, out: &Path, t: f32) -> Result<()> {
    let store = ShowStore::open(&cfg.web.data_dir)?;
    let mut src = content.build(&cfg, &store)?;
    let mut frame = optimizer::optimize_for(&src.drawing(Duration::from_secs_f32(t)), &cfg.optimizer.calibrated(&cfg.calibration.clone().sanitized()), cfg.output.pps, content.default_smoothing());
    cfg.calibration.clone().sanitized().apply_frame(&mut frame);
    std::fs::write(out, preview::frame_to_svg(&frame))?;

    let lit = frame.iter().filter(|p| p.is_lit()).count();
    let pps = cfg.output.pps as f32;
    println!(
        "{}: {} points ({} lit, {} blank), scan {:.1} ms -> {:.1} Hz refresh at {} pps -> {}",
        src.name(),
        frame.len(),
        lit,
        frame.len() - lit,
        frame.len() as f32 / pps * 1000.0,
        pps / frame.len() as f32,
        cfg.output.pps,
        out.display()
    );
    Ok(())
}
