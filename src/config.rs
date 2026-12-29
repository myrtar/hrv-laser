//! The config file (TOML): which output and laser, the calibration to start from, path
//! planning, the web UI and the rest. Anything left out takes its default.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::Deserialize;

use crate::calibration::Calibration;
use crate::gate::LaserPinConfig;
use crate::laser::LaserConfig;
use crate::optimizer::OptimizerConfig;
use crate::source::{SvgConfig, TextConfig};

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Config {
    pub output: OutputConfig,
    pub laser: LaserConfig,
    /// Laser on/off driven from a GPIO pin. Absent = no pin.
    pub laser_pin: Option<LaserPinConfig>,
    pub calibration: Calibration,
    pub optimizer: OptimizerConfig,
    pub audio: AudioConfig,
    pub helios: crate::dac::helios::HeliosConfig,
    pub svg: SvgConfig,
    pub text: TextConfig,
    pub web: WebConfig,
    pub setup: SetupConfig,
    /// The RTL-SDR radio receiver for Radio items. Absent = off.
    pub sdr: crate::sdr::SdrConfig,
}

/// Setup mode: the laser used as a screen to join a Wi-Fi network, for a host with no
/// screen of its own.
#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct SetupConfig {
    /// Watch for a keyboard on this host, and take the laser over when one appears. Turn it
    /// off on a machine that always has a keyboard, or the show never gets to start.
    pub enabled: bool,
}

impl Default for SetupConfig {
    fn default() -> Self {
        Self { enabled: true }
    }
}

/// The web UI and the show data it edits.
#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct WebConfig {
    pub enabled: bool,
    /// Address to listen on; 0.0.0.0 = every network interface (Ethernet and Wi-Fi).
    pub bind: String,
    /// If set, the UI and API ask for it (any user name). Leave empty only on a trusted network.
    pub password: String,
    /// Where show.json and uploaded media live (relative to where the program is started).
    pub data_dir: PathBuf,
    /// A second listener that sends every request on to the panel: port 80, for the
    /// captive portal on the Ethernet port and plain `http://<pi>/`. Empty = off.
    pub portal_bind: String,
}

impl Default for WebConfig {
    fn default() -> Self {
        Self { enabled: true, bind: "0.0.0.0:8080".into(), password: String::new(), data_dir: "show".into(), portal_bind: "0.0.0.0:80".into() }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Backend {
    Sim,
    Audio,
    /// Helios USB laser DAC (`[helios]`).
    Helios,
}

impl Backend {
    /// As written in the config; also the key a calibration is saved under.
    pub fn name(self) -> &'static str {
        match self {
            Self::Sim => "sim",
            Self::Audio => "audio",
            Self::Helios => "helios",
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct OutputConfig {
    pub backend: Backend,
    /// Galvo scan rate, points per second.
    pub pps: u32,
    /// DAC resolution per channel, 1..=16. Backends with a fixed resolution (audio) ignore it.
    pub bits: u8,
    /// Points per DAC write.
    pub chunk: usize,
    /// How often animated sources are re-rendered.
    pub fps: f32,
}

impl Default for OutputConfig {
    fn default() -> Self {
        Self { backend: Backend::Sim, pps: 20_000, bits: 8, chunk: 64, fps: 30.0 }
    }
}

/// Used when `output.backend = "audio"`.
#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct AudioConfig {
    /// ALSA device name, e.g. "default", "hw:CARD=IQaudIODAC" (see `aplay -L`).
    pub device: String,
    pub rate: u32,
    /// 2 = X/Y only. 3+ = channel 2 carries laser drive.
    pub channels: u32,
    /// Card buffer length; also the latency from frame swap to beam.
    pub buffer_ms: f32,
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self { device: "default".into(), rate: 48_000, channels: 2, buffer_ms: 20.0 }
    }
}

impl Config {
    /// Loads `path` if it exists, otherwise defaults.
    pub fn load(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))
    }

    /// The colour channels free for signals (`crate::signals`), by index (red, green, blue,
    /// intensity): only the Helios has any, and only those not carrying the laser. The
    /// simulator goes by `[helios] channels` too, so a Helios config can be tried on it.
    pub fn signal_channels(&self) -> Vec<usize> {
        use crate::dac::helios::Channel;
        if self.output.backend == Backend::Audio {
            return Vec::new();
        }
        [Channel::Red, Channel::Green, Channel::Blue, Channel::Intensity]
            .into_iter()
            .filter(|c| !self.helios.channels.contains(c))
            .map(|c| c as usize)
            .collect()
    }

    pub fn validate(&self) -> Result<()> {
        let o = &self.output;
        if !(1..=16).contains(&o.bits) {
            bail!("output.bits must be 1..=16, got {}", o.bits);
        }
        if o.pps == 0 || !(o.fps.is_finite() && o.fps > 0.0) {
            bail!("output.pps and output.fps must be positive");
        }
        if o.backend == Backend::Helios {
            self.helios.validate(o.pps)?;
        }
        if self.audio.channels < 2 {
            bail!("audio.channels must be at least 2 (X, Y)");
        }
        if let crate::laser::LaserConfig::Analog { min, max } = self.laser {
            if !(0.0..=1.0).contains(&min) || !(0.0..=1.0).contains(&max) || min > max {
                bail!("laser.min/max must satisfy 0 <= min <= max <= 1");
            }
        }
        let opt = &self.optimizer;
        if !(opt.max_lit_step > 0.0 && opt.max_blank_step > 0.0) {
            bail!("optimizer step sizes must be positive");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dac::helios::Channel;

    #[test]
    fn only_the_helios_channels_not_carrying_the_laser_are_free_for_signals() {
        let mut cfg = Config::default();
        assert!(cfg.signal_channels().is_empty(), "the default: all four drive the laser");
        cfg.output.backend = Backend::Audio;
        cfg.helios.channels = vec![Channel::Green];
        assert!(cfg.signal_channels().is_empty(), "a sound card has no colour channels");
        cfg.output.backend = Backend::Sim;
        assert_eq!(cfg.signal_channels(), [0, 2, 3], "the simulator stands in for the Helios");
        cfg.output.backend = Backend::Helios;
        cfg.helios.channels = vec![Channel::Green];
        assert_eq!(cfg.signal_channels(), [0, 2, 3], "red, blue, intensity");
        cfg.helios.channels = vec![Channel::Red, Channel::Green, Channel::Blue, Channel::Intensity];
        assert!(cfg.signal_channels().is_empty(), "the default: all four drive the laser");
    }
}
