mod calibration;
mod config;
mod control;
mod dac;
mod engine;
mod font;
mod frame;
mod geom;
mod laser;
mod optimizer;
mod output;
mod preview;
mod source;

use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

use anyhow::Result;
use clap::{Parser, Subcommand};

use config::{Backend, Config};
use control::Command;
use dac::{Dac, SimDac};
use engine::Engine;
use output::Streamer;
use source::SourceSpec;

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
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Drive the output, reading commands from stdin. Optionally start with content,
    /// e.g. `run pattern circle`, `run svg drawing.svg`, `run marquee HELLO`.
    Run {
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
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let mut cfg = Config::load(&cli.config)?;
    if let Some(pps) = cli.pps {
        cfg.output.pps = pps;
    }
    if let Some(bits) = cli.bits {
        cfg.output.bits = bits;
    }
    cfg.validate()?;

    match cli.cmd {
        Cmd::Run { content } => {
            let initial = (!content.is_empty()).then(|| content_spec(&content)).transpose()?;
            run(cfg, initial)
        }
        Cmd::Preview { content, out, t } => preview(cfg, &content_spec(&content)?, &out, t),
    }
}

/// Parses CLI words with the same grammar as interactive commands.
fn content_spec(words: &[String]) -> Result<SourceSpec> {
    match Command::parse(&words.join(" "))? {
        Command::Show(spec) => Ok(spec),
        _ => anyhow::bail!("expected content: pattern <name> | svg <file> | text <words> | marquee <words>"),
    }
}

fn run(cfg: Config, initial: Option<SourceSpec>) -> Result<()> {
    let o = &cfg.output;
    let dac: Box<dyn Dac> = match o.backend {
        Backend::Sim => Box::new(SimDac::new(o.pps, o.bits)),
        #[cfg(feature = "alsa")]
        Backend::Audio => Box::new(dac::AudioDac::open(&cfg.audio, o.pps)?),
        #[cfg(not(feature = "alsa"))]
        Backend::Audio => anyhow::bail!("built without audio support (enable the `alsa` feature)"),
    };
    eprintln!("output: {} dac, {}-bit, {} pps, laser {:?}", dac.name(), dac.bits(), o.pps, cfg.laser);
    eprintln!("{}", Command::HELP);

    let streamer = Streamer::spawn(dac, cfg.optimizer.clone(), cfg.laser.clone(), o.chunk)?;
    let (tx, rx) = mpsc::channel();
    if let Some(spec) = initial {
        tx.send(Command::Show(spec))?;
    }
    control::spawn_stdin(tx)?;
    Engine::new(streamer, cfg).run(rx)
}

fn preview(cfg: Config, spec: &SourceSpec, out: &PathBuf, t: f32) -> Result<()> {
    let mut src = spec.build(&cfg)?;
    let mut frame = optimizer::optimize(&src.drawing(Duration::from_secs_f32(t)), &cfg.optimizer);
    cfg.calibration.apply_frame(&mut frame);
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
