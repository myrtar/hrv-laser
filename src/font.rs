//! Single-stroke (Hershey) font. Each glyph is a handful of open polylines, which is
//! what a laser wants: outline fonts would trace every letter twice.
//!
//! Data: assets/hershey (see NOTICE there for the required acknowledgements).

use std::sync::OnceLock;

use anyhow::{anyhow, bail, Context, Result};

use crate::geom::{Polyline, Vec2};

const JHF: &str = include_str!("../assets/hershey/hershey.jhf");
const ROMAN_SIMPLEX: &str = include_str!("../assets/hershey/romans.hmp");

/// Font units, y down, as stored in the data.
const CAP_TOP: f32 = -12.0;
const BASELINE: f32 = 9.0;
/// Height of a capital letter in font units.
pub const CAP_HEIGHT: f32 = BASELINE - CAP_TOP;

struct Glyph {
    left: i8,
    right: i8,
    strokes: Vec<Vec<(i8, i8)>>,
}

pub struct StrokeFont {
    /// Indexed by `char as u32 - 32`; `None` where the data lacks the glyph.
    glyphs: Vec<Option<Glyph>>,
}

impl StrokeFont {
    pub fn roman_simplex() -> &'static StrokeFont {
        static FONT: OnceLock<StrokeFont> = OnceLock::new();
        FONT.get_or_init(|| {
            let mut font = Self::parse(JHF, ROMAN_SIMPLEX).expect("bundled Hershey font is valid");
            // This compilation lacks the underscore glyph.
            font.glyphs[('_' as usize) - 32].get_or_insert(Glyph { left: -8, right: 8, strokes: vec![vec![(-8, 12), (8, 12)]] });
            font
        })
    }

    /// `jhf`: glyph definitions. `hmp`: which glyph numbers make up this font, in ASCII
    /// order from space, as "first last" ranges ("n 0" = a single glyph).
    fn parse(jhf: &str, hmp: &str) -> Result<Self> {
        let mut by_number = std::collections::HashMap::new();
        let mut lines = jhf.lines();
        while let Some(line) = lines.next() {
            if line.trim().is_empty() {
                continue;
            }
            // Records longer than 72 columns wrap onto following lines.
            let mut record = line.to_string();
            let needed = 8 + 2 * field(&record, 5..8)?;
            while record.len() < needed {
                record.push_str(lines.next().ok_or_else(|| anyhow!("truncated glyph record"))?);
            }
            let number = field(&record, 0..5)?;
            by_number.insert(number, parse_glyph(&record[8..needed])?);
        }

        let mut glyphs = Vec::new();
        for range in hmp.lines().filter(|l| !l.trim().is_empty()) {
            let mut nums = range.split_whitespace().map(str::parse::<usize>);
            let (Some(Ok(first)), Some(Ok(last))) = (nums.next(), nums.next()) else {
                bail!("bad mapping line {range:?}");
            };
            for n in first..=last.max(first) {
                glyphs.push(by_number.remove(&n));
            }
        }
        Ok(Self { glyphs })
    }

    fn glyph(&self, c: char) -> &Glyph {
        let i = (c as u32).wrapping_sub(32) as usize;
        match self.glyphs.get(i) {
            Some(Some(g)) => g,
            _ => self.glyph('?'),
        }
    }

    /// Lays `text` out on one line. Font units, y up, baseline at y = 0, starting at x = 0.
    /// Returns the strokes and the total advance width.
    pub fn layout(&self, text: &str) -> (Vec<Polyline>, f32) {
        let mut strokes = Vec::new();
        let mut pen_x = 0.0;
        for c in text.chars() {
            let g = self.glyph(c);
            for s in &g.strokes {
                strokes.push(Polyline::open(
                    s.iter()
                        .map(|&(x, y)| Vec2::new(pen_x + (x - g.left) as f32, BASELINE - y as f32))
                        .collect(),
                ));
            }
            pen_x += (g.right - g.left) as f32;
        }
        (strokes, pen_x)
    }
}

fn field(record: &str, range: std::ops::Range<usize>) -> Result<usize> {
    let s = record.get(range).ok_or_else(|| anyhow!("short glyph record {record:?}"))?;
    s.trim().parse().with_context(|| format!("bad number {s:?} in glyph record"))
}

/// Coordinate pairs, each char offset from 'R'. First pair is the left/right bearing,
/// " R" lifts the pen.
fn parse_glyph(body: &str) -> Result<Glyph> {
    let b = body.as_bytes();
    if b.len() < 2 {
        bail!("empty glyph");
    }
    let coord = |c: u8| (c as i16 - b'R' as i16) as i8;
    let mut strokes = vec![Vec::new()];
    for pair in b[2..].chunks_exact(2) {
        if pair == b" R" {
            strokes.push(Vec::new());
        } else {
            strokes.last_mut().unwrap().push((coord(pair[0]), coord(pair[1])));
        }
    }
    strokes.retain(|s| !s.is_empty());
    Ok(Glyph { left: coord(b[0]), right: coord(b[1]), strokes })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_font_covers_printable_ascii() {
        let f = StrokeFont::roman_simplex();
        assert!(f.glyphs.len() >= 95);
        assert!(f.glyphs[..95].iter().all(Option::is_some));
        assert!(f.glyph(' ').strokes.is_empty());
        for c in ('!'..='~').filter(|c| *c != ' ') {
            assert!(!f.glyph(c).strokes.is_empty(), "{c:?} has no strokes");
        }
    }

    #[test]
    fn capital_a_spans_baseline_to_cap_height() {
        let (strokes, width) = StrokeFont::roman_simplex().layout("A");
        assert_eq!(strokes.len(), 3);
        let ys: Vec<f32> = strokes.iter().flat_map(|s| s.points.iter().map(|p| p.y)).collect();
        assert_eq!(ys.iter().cloned().fold(f32::MAX, f32::min), 0.0);
        assert_eq!(ys.iter().cloned().fold(f32::MIN, f32::max), CAP_HEIGHT);
        assert!(width > 0.0);
    }

    #[test]
    fn layout_advances_pen() {
        let f = StrokeFont::roman_simplex();
        let (_, one) = f.layout("H");
        let (strokes, two) = f.layout("HH");
        assert_eq!(two, 2.0 * one);
        assert!(strokes.last().unwrap().points[0].x >= one);
    }

    #[test]
    fn unknown_chars_fall_back_to_question_mark() {
        let f = StrokeFont::roman_simplex();
        assert_eq!(f.layout("é").0.len(), f.layout("?").0.len());
    }
}
