//! Content producers. Each source turns its input (SVG, text, test shapes...) into a
//! `Drawing` on demand; it never deals with points, timing or hardware.

mod svg;
mod test_pattern;
mod text;

pub use svg::{SvgConfig, SvgSource};
pub use test_pattern::TestPattern;
pub use text::{Text, TextConfig};

use std::path::PathBuf;
use std::time::Duration;

use anyhow::Result;

use crate::config::Config;
use crate::geom::Drawing;

pub trait Source: Send {
    fn name(&self) -> String;

    /// The drawing at time `t` since this source became active.
    fn drawing(&mut self, t: Duration) -> Drawing;

    /// Static sources are rendered once; animated ones every engine tick.
    fn is_static(&self) -> bool {
        false
    }

    /// Lets a playlist move on, e.g. once a marquee has scrolled through.
    fn finished(&self, _t: Duration) -> bool {
        false
    }
}

/// A request for content, as it arrives from any input.
#[derive(Clone, Debug, PartialEq)]
pub enum SourceSpec {
    Pattern(String),
    Svg(PathBuf),
    Text(String),
    Marquee(String),
}

impl SourceSpec {
    pub fn build(&self, cfg: &Config) -> Result<Box<dyn Source>> {
        Ok(match self {
            Self::Pattern(name) => Box::new(TestPattern::parse(name)?),
            Self::Svg(path) => Box::new(SvgSource::load(path, &cfg.svg)?),
            Self::Text(s) => Box::new(Text::new(s, false, &cfg.text)),
            Self::Marquee(s) => Box::new(Text::new(s, true, &cfg.text)),
        })
    }
}
