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

/// A glyph ready to lay out: font units, y up, baseline at 0, x from the pen position.
struct Glyph {
    advance: f32,
    strokes: Vec<Vec<Vec2>>,
}

pub struct StrokeFont {
    /// Indexed by `char as u32 - 32`; `None` where the data lacks the glyph.
    glyphs: Vec<Option<Glyph>>,
    /// Capitals only: lowercase is drawn as uppercase.
    caps_only: bool,
}

impl StrokeFont {
    pub fn roman_simplex() -> &'static StrokeFont {
        static FONT: OnceLock<StrokeFont> = OnceLock::new();
        FONT.get_or_init(|| {
            let mut font = Self::parse(JHF, ROMAN_SIMPLEX).expect("bundled Hershey font is valid");
            // This compilation lacks the underscore glyph.
            font.glyphs[('_' as usize) - 32].get_or_insert(Glyph { advance: 16.0, strokes: vec![vec![Vec2::new(0.0, -3.0), Vec2::new(16.0, -3.0)]] });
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
        Ok(Self { glyphs, caps_only: false })
    }

    fn glyph(&self, c: char) -> &Glyph {
        let c = if self.caps_only { c.to_ascii_uppercase() } else { c };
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
                strokes.push(Polyline::open(s.iter().map(|&p| Vec2::new(pen_x + p.x, p.y)).collect()));
            }
            pen_x += g.advance;
        }
        (strokes, pen_x)
    }
}

/// The laser font: capitals, digits and ASCII symbols, drawn for scanning speed. Same
/// cap height (21 units) and advance widths as the Hershey font, so layouts don't change.
///
/// Each glyph is `(char, advance, drawing)`. Drawings: `M x y` starts a stroke, `L x y ..`
/// draws lines, `A cx cy rx ry from to` an elliptical arc (degrees, counterclockwise when
/// `to` > `from`) in steps of at most 30°, under the optimizer's corner angle so curves
/// cost no pauses, and `D x y` a dot (a tiny stroke). `~c` mirrors glyph `c` left to
/// right, `@c` turns it half round. Units: y up from the baseline, x from the pen.
const LASER: &[(char, f32, &str)] = &[
    (' ', 16.0, ""),
    ('A', 18.0, "M 1 0 L 9 21 L 17 0 M 4 7 L 14 7"),
    ('B', 21.0, "M 4 11 L 12 11 A 12 16 5 5 -90 90 L 4 21 L 4 0 L 13 0 A 13 5.5 5 5.5 -90 90"),
    ('C', 21.0, "A 10.5 10.5 7.5 10.5 40 320"),
    ('D', 21.0, "M 4 0 L 4 21 L 10 21 A 10 10.5 8 10.5 90 -90 L 4 0"),
    ('E', 19.0, "M 17 21 L 4 21 L 4 0 L 17 0 M 4 11 L 13 11"),
    ('F', 18.0, "M 17 21 L 4 21 L 4 0 M 4 11 L 13 11"),
    ('G', 21.0, "A 10.5 10.5 7.5 10.5 45 360 L 12 10.5"),
    ('H', 22.0, "M 4 21 L 4 0 M 4 11 L 18 11 M 18 21 L 18 0"),
    ('I', 8.0, "M 4 0 L 4 21"),
    ('J', 16.0, "M 12 21 L 12 6 A 7 6 5 6 0 -180"),
    ('K', 21.0, "M 4 21 L 4 0 M 18 21 L 5 11 L 18 0"),
    ('L', 17.0, "M 4 21 L 4 0 L 16 0"),
    ('M', 24.0, "M 4 0 L 4 21 L 12 6 L 20 21 L 20 0"),
    ('N', 22.0, "M 4 0 L 4 21 L 18 0 L 18 21"),
    ('O', 22.0, "A 11 10.5 8 10.5 0 360"),
    ('P', 21.0, "M 4 0 L 4 21 L 13 21 A 13 15.5 5 5.5 90 -90 L 4 10"),
    ('Q', 22.0, "A 11 10.5 8 10.5 -60 300 L 19 -2"),
    ('R', 21.0, "M 4 0 L 4 21 L 13 21 A 13 15.5 5 5.5 90 -90 L 4 10 L 18 0"),
    ('S', 20.0, "A 10 15.75 6.5 5.25 20 270 A 10 5.25 6.5 5.25 90 -160"),
    ('T', 16.0, "M 1 21 L 15 21 L 8 21 L 8 0"),
    ('U', 22.0, "M 4 21 L 4 7 A 11 7 7 7 180 360 L 18 21"),
    ('V', 18.0, "M 1 21 L 9 0 L 17 21"),
    ('W', 24.0, "M 2 21 L 7 0 L 12 12 L 17 0 L 22 21"),
    ('X', 20.0, "M 3 21 L 17 0 M 17 21 L 3 0"),
    ('Y', 18.0, "M 1 21 L 9 10 L 9 0 M 17 21 L 9 10"),
    ('Z', 20.0, "M 3 21 L 17 21 L 3 0 L 17 0"),
    ('0', 20.0, "A 10 10.5 6.5 10.5 0 360"),
    ('1', 20.0, "M 6 17 L 10 21 L 10 0"),
    ('2', 20.0, "A 10 15 6.5 6 160 -20 L 3 0 L 17 0"),
    ('3', 20.0, "A 10 15.75 6 5.25 150 -90 A 10 5.25 6.5 5.25 90 -150"),
    ('4', 20.0, "M 14 0 L 14 21 L 3 6 L 18 6"),
    ('5', 20.0, "M 16 21 L 5 21 L 4.5 11 A 10 6.5 6.5 6.5 135 -150"),
    ('6', 20.0, "A 10 10.5 6.5 10.5 60 270 A 10 6.5 6.5 6.5 270 560"),
    ('7', 20.0, "M 3 21 L 17 21 L 8 0"),
    ('8', 20.0, "A 10 5.25 6.5 5.25 90 450 A 10 15.75 5.5 5.25 270 -90"),
    ('9', 20.0, "@6"),
    ('!', 10.0, "M 5 21 L 5 7 D 5 0.5"),
    ('"', 16.0, "M 6 21 L 6 15 M 10 21 L 10 15"),
    ('#', 21.0, "M 8 18 L 7 3 M 14 18 L 13 3 M 4 14 L 17 14 M 4 7 L 17 7"),
    ('$', 20.0, "A 10 15.75 6.5 5.25 20 270 A 10 5.25 6.5 5.25 90 -160 M 10 24 L 10 -3"),
    ('%', 24.0, "M 18 21 L 6 0 D 7 17 D 17 4"),
    ('&', 26.0, "M 19 0 L 8.03 14.17 A 10.5 17 3.5 4 225 -45 L 5.3 7.7 A 8.5 4.5 4.5 4.5 135 330 L 18 9"),
    ('\'', 10.0, "M 5 21 L 5 15"),
    ('(', 14.0, "A 15 9 10 16 120 240"),
    (')', 14.0, "~("),
    ('*', 16.0, "M 8 15 L 8 3 M 3 12 L 13 6 M 3 6 L 13 12"),
    ('+', 26.0, "M 13 16 L 13 2 M 6 9 L 20 9"),
    (',', 8.0, "M 5 2 L 3 -3"),
    ('-', 26.0, "M 7 9 L 19 9"),
    ('.', 8.0, "D 4 0.5"),
    ('/', 22.0, "M 19 23 L 3 -3"),
    (':', 8.0, "D 4 12 D 4 0.5"),
    (';', 8.0, "D 4 12 M 5 2 L 3 -3"),
    ('<', 24.0, "M 19 16 L 5 9 L 19 2"),
    ('=', 26.0, "M 6 12 L 20 12 M 6 6 L 20 6"),
    ('>', 24.0, "~<"),
    ('?', 18.0, "A 9 15.5 6 5.5 160 -70 L 9 6 D 9 0.5"),
    ('@', 27.0, "A 13.5 10.5 4 4.5 0 360 L 17.5 7 A 13.5 10.5 10 10.5 -25 300"),
    ('[', 14.0, "M 11 23 L 5 23 L 5 -5 L 11 -5"),
    ('\\', 14.0, "M 1 23 L 13 -3"),
    (']', 14.0, "~["),
    ('^', 16.0, "M 3 13 L 8 21 L 13 13"),
    ('_', 16.0, "M 0 -3 L 16 -3"),
    ('`', 8.0, "M 3 21 L 5 17"),
    ('{', 14.0, "M 10 24 L 8 23 L 7 21 L 7 12 L 4 9 L 7 6 L 7 -3 L 8 -5 L 10 -6"),
    ('|', 8.0, "M 4 23 L 4 -5"),
    ('}', 14.0, "~{"),
    ('~', 24.0, "M 3 7 L 5 10 L 8 11 L 12 9 L 16 7 L 19 8 L 21 11"),
];

/// Turns a `LASER` drawing into strokes (`table` for `~` and `@`).
fn draw_design(src: &str, advance: f32, table: &[(char, f32, &str)]) -> Vec<Vec<Vec2>> {
    if let Some(rest) = src.strip_prefix('~').or_else(|| src.strip_prefix('@')) {
        let of = rest.chars().next().unwrap();
        let &(_, w, d) = table.iter().find(|g| g.0 == of).expect("mirrored glyph is in the table");
        let half_turn = src.starts_with('@');
        return draw_design(d, w, table)
            .into_iter()
            .map(|s| s.into_iter().map(|p| if half_turn { Vec2::new(advance - p.x, CAP_HEIGHT - p.y) } else { Vec2::new(advance - p.x, p.y) }).collect())
            .collect();
    }
    let mut strokes: Vec<Vec<Vec2>> = Vec::new();
    let mut nums = Vec::new();
    let mut cmd = ' ';
    let flush = |cmd: char, nums: &mut Vec<f32>, strokes: &mut Vec<Vec<Vec2>>| {
        let push = |strokes: &mut Vec<Vec<Vec2>>, p: Vec2| {
            let s = strokes.last_mut().unwrap();
            if s.last().is_none_or(|q| q.dist(p) > 1e-3) {
                s.push(p);
            }
        };
        match cmd {
            'M' => strokes.push(vec![Vec2::new(nums[0], nums[1])]),
            'L' => {
                for xy in nums.chunks(2) {
                    push(strokes, Vec2::new(xy[0], xy[1]));
                }
            }
            'A' => {
                let (cx, cy, rx, ry, from, to) = (nums[0], nums[1], nums[2], nums[3], nums[4], nums[5]);
                if strokes.is_empty() {
                    strokes.push(Vec::new());
                }
                for p in arc_points(cx, cy, rx, ry, from, to) {
                    push(strokes, p);
                }
            }
            'D' => strokes.push(vec![Vec2::new(nums[0] - 0.15, nums[1]), Vec2::new(nums[0] + 0.15, nums[1])]),
            _ => {}
        }
        nums.clear();
    };
    for tok in src.split_whitespace() {
        match tok {
            "M" | "L" | "A" | "D" => {
                flush(cmd, &mut nums, &mut strokes);
                cmd = tok.chars().next().unwrap();
            }
            n => nums.push(n.parse().expect("number in a LASER drawing")),
        }
    }
    flush(cmd, &mut nums, &mut strokes);
    strokes.retain(|s| s.len() > 1);
    strokes
}

/// Letters and digits are drawn this much narrower than designed, about the middle of
/// their space (which stays the same, so layouts don't move): every horizontal line
/// shrinks, and ink is most of what text costs to scan.
const LASER_CONDENSE: f32 = 1.0;

/// Turning per vertex on curves: just under the optimizer's corner angle (35°), so a curve
/// costs no pauses, with as few vertices (each at least a point) as that allows.
const ARC_TURN: f32 = 33.0;

/// Points along an elliptical arc, placed where its direction has turned `ARC_TURN` since
/// the last, rather than at equal angles: on an ellipse those turn fastest at the ends of
/// the long axis, where equal steps would make corners.
fn arc_points(cx: f32, cy: f32, rx: f32, ry: f32, from: f32, to: f32) -> Vec<Vec2> {
    let at = |a: f32| Vec2::new(cx + rx * a.to_radians().cos(), cy + ry * a.to_radians().sin());
    let heading = |a: f32| {
        let a = a.to_radians();
        let sign = if to >= from { 1.0 } else { -1.0 };
        (sign * ry * a.cos()).atan2(-sign * rx * a.sin())
    };
    let steps = ((to - from).abs() * 4.0).ceil().max(1.0) as usize;
    let mut out = vec![at(from)];
    let mut last = heading(from);
    let mut turned = 0.0f32;
    for i in 1..=steps {
        let a = from + (to - from) * i as f32 / steps as f32;
        let h = heading(a);
        let mut d = h - last;
        while d > std::f32::consts::PI {
            d -= std::f32::consts::TAU;
        }
        while d < -std::f32::consts::PI {
            d += std::f32::consts::TAU;
        }
        turned += d.abs();
        last = h;
        if turned >= ARC_TURN.to_radians() || i == steps {
            out.push(at(a));
            turned = 0.0;
        }
    }
    out
}

/// Which font text is drawn in (`[text] font` in the config).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FontName {
    /// Hershey Roman Simplex: classic, with lowercase.
    #[default]
    Hershey,
    /// The laser font: capitals only, about 10–25 % quicker to scan.
    Laser,
}

static TEXT_FONT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Chooses the font all text is drawn in, at startup.
pub fn set_text_font(font: FontName) {
    TEXT_FONT.store(font == FontName::Laser, std::sync::atomic::Ordering::Relaxed);
}

impl StrokeFont {
    pub fn named(name: FontName) -> &'static StrokeFont {
        match name {
            FontName::Hershey => Self::roman_simplex(),
            FontName::Laser => Self::laser(),
        }
    }

    /// The font text is drawn in by default, as chosen at startup (`[text] font`).
    pub fn text() -> &'static StrokeFont {
        if TEXT_FONT.load(std::sync::atomic::Ordering::Relaxed) {
            Self::laser()
        } else {
            Self::roman_simplex()
        }
    }

    /// The laser font (capitals, digits, ASCII symbols), built for scanning speed.
    pub fn laser() -> &'static StrokeFont {
        static FONT: OnceLock<StrokeFont> = OnceLock::new();
        FONT.get_or_init(|| Self::laser_with(LASER_CONDENSE))
    }

    fn laser_with(condense: f32) -> Self {
        let mut glyphs: Vec<Option<Glyph>> = (0..95).map(|_| None).collect();
        for &(c, advance, design) in LASER {
            let mut strokes = draw_design(design, advance, LASER);
            if c.is_ascii_alphanumeric() {
                for p in strokes.iter_mut().flatten() {
                    p.x = advance / 2.0 + (p.x - advance / 2.0) * condense;
                }
            }
            glyphs[c as usize - 32] = Some(Glyph { advance, strokes });
        }
        Self { glyphs, caps_only: true }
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
    let coord = |c: u8| (c as i16 - b'R' as i16) as f32;
    let left = coord(b[0]);
    let mut strokes = vec![Vec::new()];
    for pair in b[2..].chunks_exact(2) {
        if pair == b" R" {
            strokes.push(Vec::new());
        } else {
            // Stored with y down from the cap top; laid out with y up from the baseline.
            strokes.last_mut().unwrap().push(Vec2::new(coord(pair[0]) - left, BASELINE - coord(pair[1])));
        }
    }
    strokes.retain(|s| !s.is_empty());
    Ok(Glyph { advance: coord(b[1]) - left, strokes })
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
    fn laser_font_covers_ascii_with_hersheys_spacing_and_is_cheaper_to_scan() {
        let (h, l) = (StrokeFont::roman_simplex(), StrokeFont::laser());
        for c in ' '..='~' {
            let g = l.glyph(c);
            assert!(c == ' ' || !g.strokes.is_empty(), "{c:?} has no strokes");
            let u = c.to_ascii_uppercase();
            assert_eq!(g.advance, h.glyph(u).advance, "{c:?} keeps Hershey's width");
            if c.is_ascii_lowercase() {
                assert_eq!(g.strokes, l.glyph(u).strokes, "{c:?} is drawn as {u:?}");
            }
        }
        // Capitals from the baseline to the cap height, as Hershey's.
        let ys: Vec<f32> = l.layout("H").0.iter().flat_map(|s| s.points.iter().map(|p| p.y)).collect();
        assert_eq!((ys.iter().cloned().fold(f32::MAX, f32::min), ys.iter().cloned().fold(f32::MIN, f32::max)), (0.0, CAP_HEIGHT));
        let total = |f: &StrokeFont| -> usize { bench::STRINGS.iter().map(|s| bench::cost(&f.layout(s).0, CAP_HEIGHT).points).sum() };
        let (th, tl) = (total(h), total(l));
        assert!(tl * 100 < th * 92, "laser font {tl} points vs Hershey {th}");
        // No accidental corners on curves: round letters scan without pauses.
        for c in ['O', 'S', '8', 'C', '6'] {
            assert_eq!(bench::cost(&l.layout(&c.to_string()).0, CAP_HEIGHT).corners, 0, "{c}");
        }
    }

    #[test]
    fn unknown_chars_fall_back_to_question_mark() {
        let f = StrokeFont::roman_simplex();
        assert_eq!(f.layout("é").0.len(), f.layout("?").0.len());
    }
}

/// Benchmark for laser fonts: what each glyph and some show strings cost to scan.
/// `cargo test --release font_bench -- --ignored --nocapture`
#[cfg(test)]
pub(crate) mod bench {
    use crate::geom::{Drawing, Polyline, Vec2};
    use crate::optimizer::{optimize, OptimizerConfig};

    /// Capital height on the field, as text is drawn by default.
    pub const HEIGHT: f32 = 0.4;
    pub const STRINGS: [&str; 6] = [
        "CQ CQ DE K0HRV",
        "HAM RADIO VILLAGE",
        "FOX HUNT 1-5",
        "12 TEAM TRASH(L)PANDA  9959",
        "12:34:56 UTC",
        "73! QSL? 50% @ #4 $5 & *",
    ];

    pub struct Cost {
        pub points: usize,
        /// Points spent on lit lines themselves, on pauses (stroke ends and corners), and dark.
        pub ink_points: usize,
        pub pause_points: usize,
        pub dark_points: usize,
        pub strokes: usize,
        pub corners: usize,
        pub vertices: usize,
        pub ink: f32,
    }

    pub fn cost(strokes: &[Polyline], cap_height_units: f32) -> Cost {
        cost_with(strokes, cap_height_units, &OptimizerConfig::default())
    }

    pub fn cost_with(strokes: &[Polyline], cap_height_units: f32, cfg: &OptimizerConfig) -> Cost {
        let cfg = cfg.clone();
        let k = HEIGHT / cap_height_units;
        let paths: Vec<Polyline> = strokes.iter().map(|s| Polyline::open(s.points.iter().map(|&p| p * k).collect())).collect();
        let cos = cfg.corner_angle_deg.to_radians().cos();
        let mut corners = 0;
        let mut ink = 0.0;
        for p in &paths {
            for w in p.points.windows(2) {
                ink += w[0].dist(w[1]);
            }
            for w in p.points.windows(3) {
                let (u, v) = (w[1] - w[0], w[2] - w[1]);
                let (lu, lv) = ((u.x * u.x + u.y * u.y).sqrt(), (v.x * v.x + v.y * v.y).sqrt());
                if lu > 1e-6 && lv > 1e-6 && (u.x * v.x + u.y * v.y) / (lu * lv) < cos {
                    corners += 1;
                }
            }
        }
        let frame = if paths.is_empty() { Vec::new() } else { optimize(&Drawing { paths: paths.clone() }, &cfg) };
        let lit = frame.iter().filter(|p| p.is_lit()).count();
        let ink_points: usize = paths.iter().flat_map(|p| p.points.windows(2)).map(|w| ((w[0].dist(w[1]) / cfg.max_lit_step).ceil() as usize).max(1)).sum();
        Cost {
            points: frame.len(),
            ink_points,
            pause_points: lit - ink_points.min(lit),
            dark_points: frame.len() - lit,
            strokes: paths.len(),
            corners,
            vertices: paths.iter().map(|p| p.points.len()).sum(),
            ink,
        }
    }

    /// The glyphs in a grid, for looking at, as SVG.
    pub fn sheet(layout: &dyn Fn(&str) -> (Vec<Polyline>, f32), cap: f32, rows: &[&str]) -> String {
        let mut svg = String::new();
        let scale = 40.0 / cap;
        for (r, row) in rows.iter().enumerate() {
            let (strokes, _) = layout(row);
            for s in strokes {
                let pts: Vec<String> = s.points.iter().map(|p: &Vec2| format!("{:.1},{:.1}", 10.0 + p.x * scale, 60.0 + r as f32 * 70.0 - p.y * scale)).collect();
                svg += &format!("<polyline points='{}' fill='none' stroke='#0f0' stroke-width='2' stroke-linecap='round' stroke-linejoin='round'/>", pts.join(" "));
            }
        }
        svg
    }
}

#[cfg(test)]
mod font_bench {
    use super::bench::*;
    use super::*;

    #[test]
    #[ignore]
    fn font_bench() {
        let (h, l) = (StrokeFont::roman_simplex(), StrokeFont::laser());
        let (mut th, mut tl) = (0, 0);
        let mut rows = Vec::new();
        for c in '!'..='~' {
            if c.is_ascii_lowercase() {
                continue;
            }
            let (a, b) = (cost(&h.layout(&c.to_string()).0, CAP_HEIGHT), cost(&l.layout(&c.to_string()).0, CAP_HEIGHT));
            th += a.points;
            tl += b.points;
            rows.push((a.points as i64 - b.points as i64, format!(
                "{c}  hershey {:4} ({} strokes {:2} corners {:2} verts)   laser {:4} ({} strokes {:2} corners {:2} verts)",
                a.points, a.strokes, a.corners, a.vertices, b.points, b.strokes, b.corners, b.vertices
            )));
        }
        rows.sort_by(|a, b| a.0.cmp(&b.0));
        for (_, r) in &rows {
            eprintln!("{r}");
        }
        let ink = |f: &StrokeFont| -> f32 { ('!'..='~').filter(|c| !c.is_ascii_lowercase()).map(|c| cost(&f.layout(&c.to_string()).0, CAP_HEIGHT).ink).sum() };
        eprintln!("INK (field units, all glyphs)  hershey {:.1}  laser {:.1}", ink(h), ink(l));
        eprintln!("ALL GLYPHS  hershey {th}  laser {tl}  ({:.0}% of hershey)", 100.0 * tl as f32 / th as f32);
        let (mut sh, mut sl) = (0, 0);
        for s in STRINGS {
            let (a, b) = (cost(&h.layout(s).0, CAP_HEIGHT), cost(&l.layout(s).0, CAP_HEIGHT));
            sh += a.points;
            sl += b.points;
            eprintln!(
                "  hershey {:5} (ink {:4} pause {:4} dark {:4})  laser {:5} (ink {:4} pause {:4} dark {:4})  {:3.0}%  {s:?}",
                a.points, a.ink_points, a.pause_points, a.dark_points, b.points, b.ink_points, b.pause_points, b.dark_points,
                100.0 * b.points as f32 / a.points as f32
            );
        }
        eprintln!("STRINGS  hershey {sh}  laser {sl}  ({:.0}% of hershey)", 100.0 * sl as f32 / sh as f32);
        for condense in [0.9f32, 0.85, 0.8] {
            let f = StrokeFont::laser_with(condense);
            let total: usize = STRINGS.iter().map(|s| cost(&f.layout(s).0, CAP_HEIGHT).points).sum();
            eprintln!("  condensed to {condense}: strings {total} ({:.0}% of hershey)", 100.0 * total as f32 / sh as f32);
        }
        // What optimizer settings (all content, not just text) would add, for discussion.
        use crate::optimizer::OptimizerConfig;
        let base = OptimizerConfig::default();
        let variants: [(&str, OptimizerConfig); 4] = [
            ("stroke-end pauses 2+2 -> 1+1", OptimizerConfig { start_dwell: 1, end_dwell: 1, ..base.clone() }),
            ("dark pauses 3+3 -> 2+2", OptimizerConfig { blank_dwell: 2, ..base.clone() }),
            ("lit step 0.020 -> 0.025", OptimizerConfig { max_lit_step: 0.025, ..base.clone() }),
            ("all three", OptimizerConfig { start_dwell: 1, end_dwell: 1, blank_dwell: 2, max_lit_step: 0.025, ..base.clone() }),
        ];
        for (name, cfg) in &variants {
            let total: usize = STRINGS.iter().map(|s| cost_with(&l.layout(s).0, CAP_HEIGHT, cfg).points).sum();
            eprintln!("  laser font + {name}: strings {total} ({:.0}% of hershey today)", 100.0 * total as f32 / sh as f32);
        }
        if let Ok(path) = std::env::var("FONT_SVG") {
            let rows = ["ABCDEFGHIJKLM", "NOPQRSTUVWXYZ", "0123456789", "!\"#$%&'()*+,-./", ":;<=>?@[\\]^_`{|}~", "CQ CQ DE K0HRV"];
            let mut svg = String::from("<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 1500 880' style='background:#000'>");
            svg += &sheet(&|t| h.layout(t), CAP_HEIGHT, &rows);
            svg += &format!("<g transform='translate(750 0)'>{}</g>", sheet(&|t| l.layout(t), CAP_HEIGHT, &rows));
            std::fs::write(path, svg + "</svg>").unwrap();
        }
    }
}
