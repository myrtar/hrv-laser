//! Content producers. Each source turns its input (SVG, text, test shapes...) into a
//! `Drawing` on demand; it never deals with points, timing or hardware.

mod test_pattern;

pub use test_pattern::TestPattern;

use std::time::Duration;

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
