//! Control plane. Every input (stdin today; web, other processes later) parses into the
//! same `Command` and sends it down one channel, so the engine doesn't care where it came from.

use std::io::BufRead;
use std::sync::mpsc::Sender;

use anyhow::{anyhow, bail, Result};

use crate::source::SourceSpec;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Axis {
    X,
    Y,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Show(SourceSpec),
    Blank,
    /// Per-axis scale; one value sets both.
    Scale(f32, f32),
    Offset(f32, f32),
    Flip(Axis),
    Swap,
    /// Laser pin timing relative to the mirrors, µs (+ = later).
    Shift(i64),
    /// Print the current calibration as TOML.
    Calibration,
    Status,
    Quit,
}

impl Command {
    pub const HELP: &'static str = "commands: pattern <name> | svg <file> | text <words> | marquee <words> \
                                    | blank | scale <s> [<sy>] | offset <x> <y> | flip x|y | swap | shift <us> | cal | status | quit";

    pub fn parse(line: &str) -> Result<Self> {
        // Commands whose argument is the rest of the line, spaces included.
        let line = line.trim();
        let (head, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        let rest = rest.trim();
        if !rest.is_empty() {
            match head {
                "svg" => return Ok(Self::Show(SourceSpec::Svg(rest.into()))),
                "text" => return Ok(Self::Show(SourceSpec::Text(rest.into()))),
                "marquee" => return Ok(Self::Show(SourceSpec::Marquee(rest.into()))),
                _ => {}
            }
        }

        let words: Vec<&str> = line.split_whitespace().collect();
        let num = |s: &str| s.parse::<f32>().map_err(|_| anyhow!("not a number: {s:?}"));
        Ok(match words.as_slice() {
            ["pattern", name] => Self::Show(SourceSpec::Pattern(name.to_string())),
            ["blank"] => Self::Blank,
            ["scale", s] => Self::Scale(num(s)?, num(s)?),
            ["scale", sx, sy] => Self::Scale(num(sx)?, num(sy)?),
            ["offset", x, y] => Self::Offset(num(x)?, num(y)?),
            ["flip", "x"] => Self::Flip(Axis::X),
            ["flip", "y"] => Self::Flip(Axis::Y),
            ["swap"] => Self::Swap,
            ["shift", us] => Self::Shift(us.parse().map_err(|_| anyhow!("shift takes whole µs, e.g. shift -300"))?),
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
        assert_eq!(Command::parse("shift -300").unwrap(), Command::Shift(-300));
        assert!(Command::parse("shift 1.5").is_err());
        assert!(Command::parse("scale big").is_err());
        assert!(Command::parse("flip z").is_err());
        assert!(Command::parse("blank now").is_err());
    }

    #[test]
    fn parses_sources_keeping_rest_of_line() {
        assert_eq!(
            Command::parse("marquee  HELLO  WORLD ").unwrap(),
            Command::Show(SourceSpec::Marquee("HELLO  WORLD".into()))
        );
        assert_eq!(
            Command::parse("svg my drawing.svg").unwrap(),
            Command::Show(SourceSpec::Svg("my drawing.svg".into()))
        );
        assert_eq!(Command::parse("pattern star").unwrap(), Command::Show(SourceSpec::Pattern("star".into())));
        assert!(Command::parse("text").is_err());
    }
}
