//! How content intensity becomes a laser drive level. Sources and the optimizer
//! always speak in intensity 0..1; this is the only place that knows whether the
//! laser can actually dim.

use serde::Deserialize;

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(tag = "modulation", rename_all = "lowercase", deny_unknown_fields)]
pub enum LaserConfig {
    /// On/off laser: fully on when intensity reaches `threshold`, otherwise off.
    Ttl {
        #[serde(default = "default_threshold")]
        threshold: f32,
    },
    /// Dimmable laser. Maps intensity (0, 1] onto drive [min, max]; 0 stays fully off.
    /// `min` is the lowest drive that still lases, so dim content stays visible.
    Analog {
        #[serde(default)]
        min: f32,
        #[serde(default = "default_max")]
        max: f32,
    },
}

fn default_threshold() -> f32 {
    0.5
}

fn default_max() -> f32 {
    1.0
}

impl Default for LaserConfig {
    fn default() -> Self {
        Self::Ttl { threshold: default_threshold() }
    }
}

impl LaserConfig {
    /// Drive level 0..1 for a given content intensity.
    pub fn drive(&self, intensity: f32) -> f32 {
        if intensity <= 0.0 {
            return 0.0;
        }
        match *self {
            Self::Ttl { threshold } => {
                if intensity >= threshold {
                    1.0
                } else {
                    0.0
                }
            }
            Self::Analog { min, max } => min + (max - min) * intensity.min(1.0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ttl_is_binary() {
        let l = LaserConfig::Ttl { threshold: 0.5 };
        assert_eq!(l.drive(0.0), 0.0);
        assert_eq!(l.drive(0.3), 0.0);
        assert_eq!(l.drive(0.5), 1.0);
        assert_eq!(l.drive(0.9), 1.0);
    }

    #[test]
    fn analog_maps_into_drive_range_and_zero_is_off() {
        let l = LaserConfig::Analog { min: 0.2, max: 0.8 };
        assert_eq!(l.drive(0.0), 0.0);
        assert!((l.drive(0.5) - 0.5).abs() < 1e-6);
        assert!((l.drive(1.0) - 0.8).abs() < 1e-6);
        assert!((l.drive(2.0) - 0.8).abs() < 1e-6);
    }

    #[test]
    fn parses_from_toml() {
        #[derive(Deserialize)]
        struct W {
            laser: LaserConfig,
        }
        let w: W = toml::from_str("[laser]\nmodulation = \"analog\"\nmin = 0.1\n").unwrap();
        assert_eq!(w.laser, LaserConfig::Analog { min: 0.1, max: 1.0 });
        let w: W = toml::from_str("[laser]\nmodulation = \"ttl\"\n").unwrap();
        assert_eq!(w.laser, LaserConfig::Ttl { threshold: 0.5 });
    }
}
