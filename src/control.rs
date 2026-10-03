//! Control plane. Every input (stdin today; web, other processes later) parses into the
//! same `Command` and sends it down one channel, so the engine doesn't care where it came from.

use std::io::BufRead;
use std::sync::mpsc::Sender;

use anyhow::{anyhow, bail, Result};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Axis {
    X,
    Y,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Pattern(String),
    Blank,
    /// Per-axis scale; one value sets both.
    Scale(f32, f32),
    Offset(f32, f32),
    Flip(Axis),
    Swap,
    /// Print the current calibration as TOML.
    Calibration,
    Status,
    Quit,
}

impl Command {
    pub const HELP: &'static str = "commands: pattern <name> | blank | scale <s> [<sy>] | offset <x> <y> \
                                    | flip x|y | swap | cal | status | quit";

    pub fn parse(line: &str) -> Result<Self> {
        let words: Vec<&str> = line.split_whitespace().collect();
        let num = |s: &str| s.parse::<f32>().map_err(|_| anyhow!("not a number: {s:?}"));
        Ok(match words.as_slice() {
            ["pattern", name] => Self::Pattern(name.to_string()),
            ["blank"] => Self::Blank,
            ["scale", s] => Self::Scale(num(s)?, num(s)?),
            ["scale", sx, sy] => Self::Scale(num(sx)?, num(sy)?),
            ["offset", x, y] => Self::Offset(num(x)?, num(y)?),
            ["flip", "x"] => Self::Flip(Axis::X),
            ["flip", "y"] => Self::Flip(Axis::Y),
            ["swap"] => Self::Swap,
            ["cal"] => Self::Calibration,
            ["status"] => Self::Status,
            ["quit" | "exit"] => Self::Quit,
            _ => bail!("{}", Self::HELP),
        })
    }
}

/// Reads commands from stdin, one per line. Sends `Quit` on EOF.
pub fn spawn_stdin(tx: Sender<Command>) -> Result<()> {
    std::thread::Builder::new().name("input-stdin".into()).spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if line.trim().is_empty() {
                continue;
            }
            match Command::parse(&line) {
                Ok(cmd) => {
                    if tx.send(cmd).is_err() {
                        return;
                    }
                }
                Err(e) => eprintln!("{e}"),
            }
        }
        let _ = tx.send(Command::Quit);
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_calibration_commands() {
        assert_eq!(Command::parse("scale 0.5").unwrap(), Command::Scale(0.5, 0.5));
        assert_eq!(Command::parse("scale 0.5 0.25").unwrap(), Command::Scale(0.5, 0.25));
        assert_eq!(Command::parse(" offset -0.1  0.2 ").unwrap(), Command::Offset(-0.1, 0.2));
        assert_eq!(Command::parse("flip y").unwrap(), Command::Flip(Axis::Y));
        assert!(Command::parse("scale big").is_err());
        assert!(Command::parse("flip z").is_err());
        assert!(Command::parse("blank now").is_err());
    }
}
