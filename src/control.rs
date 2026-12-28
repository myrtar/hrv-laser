//! Control plane. Every input (stdin, the web UI, API clients) produces the same
//! `Command` and sends it down one channel, so the engine doesn't care where it came from.

use std::io::BufRead;
use std::sync::mpsc::Sender;

use anyhow::{anyhow, bail, Result};
use serde::Deserialize;

use crate::calibration::Distortion;
use crate::source::{Content, Effects};

#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Axis {
    X,
    Y,
}

/// What to do with the live calibration.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CalOp {
    /// Print it as a `[calibration]` TOML block.
    Print,
    /// Store it with the show; it then loads on every start, over the config file.
    Save,
    /// Drop live changes: back to the saved calibration (or the config file's).
    Revert,
    /// Delete the saved calibration and use the config file's again.
    Forget,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// Show this now, over the playlist, until released.
    Take(Content),
    /// The same, with effects, a size (× the show size) and a smoothing (unset = the
    /// content's), as an item has: from the web editor's "Take now" and a group member's ▶.
    TakeWith(Content, Effects, f32, Option<f32>),
    /// End the take; the playlist carries on.
    Release,
    Next,
    Prev,
    /// Jump to a playlist item by id.
    Play(String),
    /// Play only this group's items, in turn, until `Hold(false)`; and the playlist slot
    /// it's locked from, if any.
    PlayGroup(String, Option<String>),
    /// Stay on the current item instead of cycling. False also lets go of a locked group.
    Hold(bool),
    /// Laser output off (mirrors parked), everything else keeps its place.
    Blackout(bool),
    /// Percent of the time to rest (parked, dark) between items, to let hardware cool.
    Rest(f32),
    /// Show-wide size, percent.
    Size(f32),
    /// Per-axis scale; one value sets both.
    Scale(f32, f32),
    Offset(f32, f32),
    Flip(Axis),
    Swap,
    /// Keystone / pincushion correction, one value at a time.
    Distort(Distortion, f32),
    /// Rotation, degrees counterclockwise.
    Rotate(f32),
    /// Safety zone edges: left, right, bottom, top (scan field, −1..1).
    Zone(f32, f32, f32, f32),
    /// Laser timing relative to the mirrors, µs (+ = later): the laser pin's, or the
    /// stream's on an output that carries both (the Helios).
    Shift(i64),
    /// Points a sharp corner is held on these galvos, as measured with the corners pattern;
    /// None = back to the config's `corner_dwell`.
    Corner(Option<u16>),
    Calibration(CalOp),
    /// A keyboard appeared on the host: setup mode takes the laser (`crate::setup`).
    SetupOpen,
    /// The keyboard went away, or setup is done with: the show comes back.
    SetupClose,
    /// A keypress from that keyboard, for whatever setup mode is asking.
    Key(crate::setup::Key),
    Status,
    Quit,
}

impl Command {
    pub const HELP: &'static str = "commands: pattern <name> | anim <name> | svg <file> | trace <file> | text <words> | marquee <words> | cw <words> | pings <file> | ild <file> \
                                    | countdown <event> | board <id> | leaders <id> | release | next | prev | play <item> | group <id> \
                                    | hold | auto | blank | unblank | rest <percent> | size <percent> | scale <s> [<sy>] | offset <x> <y> \
                                    | flip x|y | swap | rotate <deg> | zone <left> <right> <bottom> <top>|off | keystone v|h <k> | pincushion x|y <k> | shift <us> | corner <points>|off | cal [save|revert|forget] | status | quit";

    pub fn parse(line: &str) -> Result<Self> {
        // Commands whose argument is the rest of the line, spaces included.
        let line = line.trim();
        let (head, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        let rest = rest.trim().to_string();
        if !rest.is_empty() {
            let content = match head {
                "svg" => Some(Content::Svg { file: rest }),
                "text" => Some(Content::text(rest)),
                "marquee" => Some(Content::marquee(rest)),
                "trace" => Some(Content::Trace { file: rest, seconds: 8.0 }),
                "cw" => Some(Content::Cw { text: rest, wpm: crate::source::cw::DEFAULT_WPM, font: None }),
                "pings" => Some(Content::Pings { file: rest, marks: None, booth: None }),
                "ild" | "ilda" => Some(Content::Ilda { file: rest, fps: crate::source::ilda::DEFAULT_FPS }),
                _ => None,
            };
            if let Some(c) = content {
                return Ok(Self::Take(c));
            }
        }

        let words: Vec<&str> = line.split_whitespace().collect();
        let num = |s: &str| s.parse::<f32>().ok().filter(|v| v.is_finite()).ok_or_else(|| anyhow!("not a number: {s:?}"));
        Ok(match words.as_slice() {
            ["pattern", name] => Self::Take(Content::Pattern { name: name.to_string() }),
            ["anim", name] => Self::Take(Content::Animation { name: name.to_string() }),
            ["countdown", event] => {
                Self::Take(Content::Countdown { event: event.to_string(), after_text: crate::show::default_after(), font: None })
            }
            ["board", id] => Self::Take(Content::board(*id, 5)),
            ["leaders", id] => Self::Take(Content::leaders(*id, 3)),
            ["release"] => Self::Release,
            ["next"] => Self::Next,
            ["prev"] => Self::Prev,
            ["play", id] => Self::Play(id.to_string()),
            ["group", id] => Self::PlayGroup(id.to_string(), None),
            ["hold"] => Self::Hold(true),
            ["auto"] => Self::Hold(false),
            ["blank" | "blackout"] => Self::Blackout(true),
            ["unblank"] => Self::Blackout(false),
            ["rest", p] => Self::Rest(num(p.trim_end_matches('%'))?),
            ["size", p] => Self::Size(num(p.trim_end_matches('%'))?),
            ["scale", s] => Self::Scale(num(s)?, num(s)?),
            ["scale", sx, sy] => Self::Scale(num(sx)?, num(sy)?),
            ["offset", x, y] => Self::Offset(num(x)?, num(y)?),
            ["flip", "x"] => Self::Flip(Axis::X),
            ["flip", "y"] => Self::Flip(Axis::Y),
            ["swap"] => Self::Swap,
            ["rotate", d] => Self::Rotate(num(d.trim_end_matches('°'))?),
            ["zone", "off"] => Self::Zone(-1.0, 1.0, -1.0, 1.0),
            ["zone", l, r, b, t] => Self::Zone(num(l)?, num(r)?, num(b)?, num(t)?),
            ["keystone", "v", k] => Self::Distort(Distortion::KeystoneV, num(k)?),
            ["keystone", "h", k] => Self::Distort(Distortion::KeystoneH, num(k)?),
            ["pincushion", "x", k] => Self::Distort(Distortion::PincushionX, num(k)?),
            ["pincushion", "y", k] => Self::Distort(Distortion::PincushionY, num(k)?),
            ["corner", "off"] => Self::Corner(None),
            ["corner", n] => Self::Corner(Some(n.parse().map_err(|_| anyhow!("corner takes whole points, e.g. corner 7"))?)),
            ["shift", us] => Self::Shift(us.parse().map_err(|_| anyhow!("shift takes whole µs, e.g. shift -300"))?),
            ["cal"] => Self::Calibration(CalOp::Print),
            ["cal", "save"] => Self::Calibration(CalOp::Save),
            ["cal", "revert"] => Self::Calibration(CalOp::Revert),
            ["cal", "forget"] => Self::Calibration(CalOp::Forget),
            ["status"] => Self::Status,
            ["quit" | "exit"] => Self::Quit,
            _ => bail!("{}", Self::HELP),
        })
    }
}

/// Reads commands from stdin, one per line. Sends `Quit` on EOF unless `keep_running`
/// (when the web UI is up, closing stdin shouldn't stop the show).
pub fn spawn_stdin(tx: Sender<Command>, keep_running: bool) -> Result<()> {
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
        if !keep_running {
            let _ = tx.send(Command::Quit);
        }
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
        assert_eq!(Command::parse("rotate -2.5").unwrap(), Command::Rotate(-2.5));
        assert_eq!(Command::parse("zone -1 1 -0.2 1").unwrap(), Command::Zone(-1.0, 1.0, -0.2, 1.0));
        assert_eq!(Command::parse("zone off").unwrap(), Command::Zone(-1.0, 1.0, -1.0, 1.0));
        assert_eq!(Command::parse("keystone v 0.1").unwrap(), Command::Distort(Distortion::KeystoneV, 0.1));
        assert_eq!(Command::parse("keystone h -0.05").unwrap(), Command::Distort(Distortion::KeystoneH, -0.05));
        assert_eq!(Command::parse("pincushion y 0.02").unwrap(), Command::Distort(Distortion::PincushionY, 0.02));
        assert!(Command::parse("keystone z 0.1").is_err());
        assert_eq!(Command::parse("cal").unwrap(), Command::Calibration(CalOp::Print));
        assert_eq!(Command::parse("cal save").unwrap(), Command::Calibration(CalOp::Save));
        assert_eq!(Command::parse("cal forget").unwrap(), Command::Calibration(CalOp::Forget));
        assert!(Command::parse("cal delete").is_err());
        assert_eq!(Command::parse("shift -300").unwrap(), Command::Shift(-300));
        assert_eq!(Command::parse("corner 7").unwrap(), Command::Corner(Some(7)));
        assert_eq!(Command::parse("corner off").unwrap(), Command::Corner(None));
        assert!(Command::parse("corner -1").is_err());
        assert!(Command::parse("shift 1.5").is_err());
        assert!(Command::parse("scale big").is_err());
        assert!(Command::parse("scale nan").is_err() && Command::parse("offset inf 0").is_err(), "finite numbers only");
        assert!(Command::parse("flip z").is_err());
        assert!(Command::parse("blank now").is_err());
    }

    #[test]
    fn parses_content_keeping_rest_of_line() {
        assert_eq!(
            Command::parse("marquee  HELLO  WORLD ").unwrap(),
            Command::Take(Content::marquee("HELLO  WORLD"))
        );
        assert_eq!(Command::parse("svg my drawing.svg").unwrap(), Command::Take(Content::Svg { file: "my drawing.svg".into() }));
        assert_eq!(Command::parse("pattern ilda").unwrap(), Command::Take(Content::Pattern { name: "ilda".into() }));
        assert_eq!(Command::parse("anim pong").unwrap(), Command::Take(Content::Animation { name: "pong".into() }));
        assert_eq!(Command::parse("trace hrv-shield.svg").unwrap(), Command::Take(Content::Trace { file: "hrv-shield.svg".into(), seconds: 8.0 }));
        assert!(matches!(Command::parse("board foxhunt").unwrap(), Command::Take(Content::Leaderboard { .. })));
        assert!(Command::parse("text").is_err());
    }

    #[test]
    fn parses_dj_commands() {
        assert_eq!(Command::parse("play callsign").unwrap(), Command::Play("callsign".into()));
        assert_eq!(Command::parse("group fun").unwrap(), Command::PlayGroup("fun".into(), None));
        assert_eq!(Command::parse("hold").unwrap(), Command::Hold(true));
        assert_eq!(Command::parse("auto").unwrap(), Command::Hold(false));
        assert_eq!(Command::parse("blank").unwrap(), Command::Blackout(true));
        assert_eq!(Command::parse("unblank").unwrap(), Command::Blackout(false));
        assert_eq!(Command::parse("release").unwrap(), Command::Release);
        assert_eq!(Command::parse("rest 25%").unwrap(), Command::Rest(25.0));
        assert_eq!(Command::parse("rest 0").unwrap(), Command::Rest(0.0));
        assert_eq!(Command::parse("size 80%").unwrap(), Command::Size(80.0));
    }
}
