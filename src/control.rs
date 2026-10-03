//! Control plane. Every input (stdin today; web, other processes later) parses into the
//! same `Command` and sends it down one channel, so the engine doesn't care where it came from.

use std::io::BufRead;
use std::sync::mpsc::Sender;

use anyhow::{bail, Result};

#[derive(Clone, Debug)]
pub enum Command {
    Pattern(String),
    Blank,
    Status,
    Quit,
}

impl Command {
    pub const HELP: &'static str = "commands: pattern <name> | blank | status | quit";

    pub fn parse(line: &str) -> Result<Self> {
        let mut words = line.split_whitespace();
        let cmd = match (words.next(), words.next()) {
            (Some("pattern"), Some(name)) => Self::Pattern(name.to_string()),
            (Some("blank"), None) => Self::Blank,
            (Some("status"), None) => Self::Status,
            (Some("quit" | "exit"), None) => Self::Quit,
            _ => bail!("{}", Self::HELP),
        };
        if words.next().is_some() {
            bail!("{}", Self::HELP);
        }
        Ok(cmd)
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
