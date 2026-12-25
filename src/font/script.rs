//! The script font: Hershey Script Simplex, a single-line cursive, made for the laser.
//!
//! Each word is drawn as one smooth stroke, so the beam runs through it without stopping
//! or blanking. Within a letter its pen lifts become short retraces (back up a stem, as a
//! hand does). Letters join where their connectors meet, and round letters (a, c, d, g, o, q),
//! whose stroke starts at the top of the bowl, are led into over the top of it. The i and j
//! dots and the t and x crosses stay separate strokes, drawn after their word. The coarse
//! Hershey polygons are smoothed into curves (a cubic B-spline on their vertices), with
//! cusps kept sharp. Digits and symbols are Roman Simplex's.

use super::{Glyph, StrokeFont, JHF, ROMAN_SIMPLEX};
use crate::geom::{Polyline, Vec2};

/// A stroke this small (font units) is a dot: the i's and j's.
const DOT: f32 = 2.5;
/// A capital's pen lift is bridged when it's this short ...
const BRIDGE: f32 = 4.5;
/// ... or when the bridge runs back along the letter's own ink, this close to it.
const RETRACE: f32 = 1.2;
/// A letter joins the word when its entry is this close to the word's end ...
const MEET: f32 = 0.75;
/// ... or with a lead-in this long at most.
const LEAD_IN: f32 = 8.0;
/// A lowercase letter starting further right than this starts on its bowl (a, c, d, g, o,
/// q), so it's led into over the top of the bowl rather than straight to its start.
const BOWL_START: f32 = 4.5;
/// Turns sharper than this are cusps: kept sharp, the curve smoothed between them.
const CUSP_DEG: f32 = 70.0;
/// Points per span of the smoothing spline.
const SPAN_POINTS: usize = 4;

/// The font, its letters rebuilt as described above.
pub(super) fn build() -> StrokeFont {
    let hmp = ROMAN_SIMPLEX.replacen("501 526", "551 576", 1).replacen("601 626", "651 676", 1);
    let mut font = StrokeFont::parse(JHF, &hmp).expect("bundled Hershey script is valid");
    font.glyphs[('_' as usize) - 32].get_or_insert(super::underscore());
    for c in ('a'..='z').chain('A'..='Z') {
        let Some(g) = font.glyphs[c as usize - 32].as_mut() else { continue };
        let lower = c.is_ascii_lowercase();
        let (main, marks) = if lower { lowercase(g) } else { capital(g) };
        g.lead_in = lower && main.first().is_some_and(|p| p.x > BOWL_START);
        g.strokes = std::iter::once(main).chain(marks.into_iter().map(|m| if m.len() > 2 { smooth(&m) } else { m })).collect();
        (g.joins_in, g.joins_out) = (lower, true);
    }
    font.connect = true;
    font
}

fn extent(s: &[Vec2]) -> f32 {
    let (lo, hi) = s.iter().fold((Vec2::new(f32::MAX, f32::MAX), Vec2::new(f32::MIN, f32::MIN)), |(lo, hi), p| {
        (Vec2::new(lo.x.min(p.x), lo.y.min(p.y)), Vec2::new(hi.x.max(p.x), hi.y.max(p.y)))
    });
    lo.dist(hi)
}

fn centre(s: &[Vec2]) -> Vec2 {
    let sum = s.iter().fold(Vec2::ZERO, |a, &p| a + p);
    sum * (1.0 / s.len() as f32)
}

/// Appends a stroke to a path; the jump between them is drawn (a retrace or a short bridge).
fn extend(path: &mut Vec<Vec2>, s: &[Vec2]) {
    let skip = usize::from(path.last().is_some_and(|q| s.first().is_some_and(|p| p.dist(*q) < 1e-3)));
    path.extend_from_slice(&s[skip..]);
}

/// A lowercase letter: every stroke up to the one that leaves for the next letter (the last
/// ending at the right edge, at connector height), as one path; dots as single points;
/// strokes after the exit (the t's and x's crosses) separate.
fn lowercase(g: &Glyph) -> (Vec<Vec2>, Vec<Vec<Vec2>>) {
    let is_dot = |s: &Vec<Vec2>| extent(s) < DOT;
    let exit = g
        .strokes
        .iter()
        .rposition(|s| !is_dot(s) && s.last().is_some_and(|p| (p.x - g.advance).abs() <= 1.5 && (2.0..=8.0).contains(&p.y)))
        .or_else(|| g.strokes.iter().rposition(|s| !is_dot(s)))
        .unwrap_or(0);
    let (mut main, mut marks) = (Vec::new(), Vec::new());
    for (i, s) in g.strokes.iter().enumerate() {
        if is_dot(s) {
            marks.push(vec![centre(s)]);
        } else if i <= exit {
            extend(&mut main, s);
        } else {
            marks.push(s.clone());
        }
    }
    (main, marks)
}

/// A capital: its strokes chained wherever the pen lift between them is short or runs back
/// along its own ink; the chain ending furthest right is the one that leads on.
fn capital(g: &Glyph) -> (Vec<Vec2>, Vec<Vec<Vec2>>) {
    let mut chains: Vec<Vec<Vec2>> = Vec::new();
    let mut ink: Vec<(Vec2, Vec2)> = Vec::new();
    for s in &g.strokes {
        let bridge = |c: &Vec<Vec2>| {
            let (a, b) = (*c.last().unwrap(), s[0]);
            a.dist(b) <= BRIDGE || (0..=8).all(|k| near_ink(a.lerp(b, k as f32 / 8.0), &ink) <= RETRACE)
        };
        match chains.last_mut() {
            Some(c) if bridge(c) => extend(c, s),
            _ => chains.push(s.clone()),
        }
        ink.extend(s.windows(2).map(|w| (w[0], w[1])));
    }
    let exit = (0..chains.len()).max_by(|&a, &b| chains[a].last().unwrap().x.total_cmp(&chains[b].last().unwrap().x)).unwrap_or(0);
    let main = chains.remove(exit);
    (main, chains)
}

fn near_ink(p: Vec2, ink: &[(Vec2, Vec2)]) -> f32 {
    ink.iter()
        .map(|&(a, b)| {
            let ab = b - a;
            let l2 = ab.x * ab.x + ab.y * ab.y;
            let t = if l2 < 1e-9 { 0.0 } else { (((p - a).x * ab.x + (p - a).y * ab.y) / l2).clamp(0.0, 1.0) };
            p.dist(a + ab * t)
        })
        .fold(f32::MAX, f32::min)
}

/// Lays out a line in the script font: each run of joined letters one smooth stroke, then
/// the dots and crosses. Font units, y up, baseline at 0. Returns the strokes and width.
pub(super) fn layout(font: &StrokeFont, text: &str) -> (Vec<Polyline>, f32) {
    let mut out = Vec::new();
    let mut marks: Vec<Vec<Vec2>> = Vec::new();
    let mut word: Vec<Vec2> = Vec::new();
    // The word so far ends on a letter that can lead on into the next.
    let mut open = false;
    let mut pen = 0.0;
    for c in text.chars() {
        let g = font.glyph(c);
        let shift = |s: &[Vec2]| -> Vec<Vec2> { s.iter().map(|p| Vec2::new(pen + p.x, p.y)).collect() };
        if g.joins_out && !g.strokes.is_empty() {
            let main = shift(&g.strokes[0]);
            let joined = open && g.joins_in && !word.is_empty() && attach(&mut word, &main, g.lead_in);
            if !joined {
                flush(&mut word, &mut out);
                word = main;
            }
            open = true;
            marks.extend(g.strokes[1..].iter().map(|s| shift(s)));
        } else {
            flush(&mut word, &mut out);
            open = false;
            out.extend(g.strokes.iter().map(|s| Polyline::open(shift(s))));
        }
        pen += g.advance;
    }
    flush(&mut word, &mut out);
    out.extend(marks.into_iter().map(Polyline::open));
    (out, pen)
}

fn flush(word: &mut Vec<Vec2>, out: &mut Vec<Polyline>) {
    if !word.is_empty() {
        out.push(Polyline::open(smooth(word)));
        word.clear();
    }
}

/// Joins a letter's path onto the word: where they meet; or with a short lead-in straight
/// to its start; or, for a round letter, into the nearest point of its bowl and back over
/// the top to its start. False if it's too far (the letter starts a new stroke).
fn attach(word: &mut Vec<Vec2>, next: &[Vec2], over_bowl: bool) -> bool {
    let end = *word.last().unwrap();
    if end.dist(next[0]) <= MEET {
        extend(word, next);
        return true;
    }
    if !over_bowl {
        if end.dist(next[0]) <= LEAD_IN {
            word.extend_from_slice(next);
            return true;
        }
        return false;
    }
    let (k, d) = next.iter().enumerate().map(|(i, p)| (i, end.dist(*p))).fold((0, f32::MAX), |b, x| if x.1 < b.1 { x } else { b });
    if d > LEAD_IN {
        return false;
    }
    // In at k, back along the letter to its start, then the whole letter.
    word.extend(next[..=k].iter().rev());
    word.extend_from_slice(&next[1..]);
    true
}

/// A path as a smooth curve: a cubic B-spline with its vertices as control points, in
/// pieces between cusps (turns sharper than `CUSP_DEG`), each piece starting and ending on
/// its end vertices, so cusps, retraces and the path's ends stay where they are.
pub(super) fn smooth(path: &[Vec2]) -> Vec<Vec2> {
    let mut pts: Vec<Vec2> = Vec::with_capacity(path.len());
    for &p in path {
        if pts.last().is_none_or(|q: &Vec2| q.dist(p) > 1e-4) {
            pts.push(p);
        }
    }
    if pts.len() < 3 {
        return pts;
    }
    let cusp_cos = CUSP_DEG.to_radians().cos();
    let mut out = vec![pts[0]];
    let mut from = 0;
    for i in 1..pts.len() {
        let cusp = i + 1 < pts.len() && {
            let (u, v) = (pts[i] - pts[i - 1], pts[i + 1] - pts[i]);
            (u.x * v.x + u.y * v.y) / (u.len() * v.len()) < cusp_cos
        };
        if cusp || i + 1 == pts.len() {
            spline(&pts[from..=i], &mut out);
            from = i;
        }
    }
    out
}

/// Appends a clamped uniform cubic B-spline on control points `c` (its first point already
/// in `out`), ending exactly on the last.
fn spline(c: &[Vec2], out: &mut Vec<Vec2>) {
    if c.len() == 2 {
        out.push(c[1]);
        return;
    }
    let (first, last) = (c[0], c[c.len() - 1]);
    let q: Vec<Vec2> = [first, first].into_iter().chain(c.iter().copied()).chain([last, last]).collect();
    for j in 0..q.len() - 3 {
        for s in 1..=SPAN_POINTS {
            let t = s as f32 / SPAN_POINTS as f32;
            let (t2, t3) = (t * t, t * t * t);
            let w = [(1.0 - t).powi(3), 3.0 * t3 - 6.0 * t2 + 4.0, -3.0 * t3 + 3.0 * t2 + 3.0 * t + 1.0, t3];
            let p = (q[j] * w[0] + q[j + 1] * w[1] + q[j + 2] * w[2] + q[j + 3] * w[3]) * (1.0 / 6.0);
            out.push(p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn_deg(a: Vec2, b: Vec2, c: Vec2) -> f32 {
        let (u, v) = (b - a, c - b);
        ((u.x * v.x + u.y * v.y) / (u.len() * v.len())).clamp(-1.0, 1.0).acos().to_degrees()
    }

    #[test]
    fn a_lowercase_word_is_one_stroke_plus_its_dots_and_crosses() {
        let f = StrokeFont::script();
        let strokes = |t: &str| f.layout(t).0;
        assert_eq!(strokes("minimum").len(), 1 + 2, "the word, and two dots");
        assert_eq!(strokes("abcdefghijklmnopqrstuvwxyz").len(), 1 + 2 + 1 + 1, "dots for i and j, crosses for t and x");
        assert_eq!(strokes("fox hunt today").len(), 3 + 1 + 2, "three words, the x's cross, two t crossbars");
        // A dot is a single point (the optimizer holds it), above the letter.
        let dots: Vec<Polyline> = strokes("i").into_iter().filter(|s| s.points.len() == 1).collect();
        assert_eq!(dots.len(), 1);
        assert!(dots[0].points[0].y > 10.0);
    }

    #[test]
    fn capitals_lead_on_when_they_end_by_the_next_letter() {
        let f = StrokeFont::script();
        // H's right half runs on into "unt"; its left stem is drawn on its own.
        let (strokes, _) = f.layout("Hunt");
        let main = &strokes[0];
        assert!(main.points.first().unwrap().x < 12.0 && main.points.last().unwrap().x > 40.0, "{:?}", main.points.first());
        // B ends in its middle: the word starts afresh.
        assert!(f.layout("Bu").0.len() >= 2);
    }

    #[test]
    fn smoothing_keeps_ends_and_cusps_and_rounds_the_rest() {
        // A zigzag's cusps stay put; a coarse curve becomes a gentle one.
        let zig = [Vec2::new(0.0, 0.0), Vec2::new(5.0, 10.0), Vec2::new(10.0, 0.0)];
        let z = smooth(&zig);
        assert_eq!(z, zig, "a cusp at the top: three straight pieces' ends, as they were");
        let arc: Vec<Vec2> = (0..=6).map(|i| Vec2::new(10.0, 0.0).rotate(i as f32 * 0.5)).collect();
        let s = smooth(&arc);
        assert_eq!((s[0], *s.last().unwrap()), (arc[0], arc[6]));
        let worst = s.windows(3).map(|w| turn_deg(w[0], w[1], w[2])).fold(0.0, f32::max);
        let coarse = arc.windows(3).map(|w| turn_deg(w[0], w[1], w[2])).fold(0.0, f32::max);
        assert!(worst < coarse / 3.0, "{worst} vs {coarse}");
    }

    #[test]
    fn layout_width_is_the_sum_of_advances() {
        let (f, h) = (StrokeFont::script(), StrokeFont::roman_simplex());
        let w = |font: &StrokeFont, t: &str| font.layout(t).1;
        assert_eq!(w(f, "0123 !?"), w(h, "0123 !?"), "digits and symbols are Roman Simplex's");
        assert!(w(f, "fox hunt") > 0.0);
        for c in ' '..='~' {
            assert!(!f.glyph(c).strokes.is_empty() || c == ' ', "{c:?}");
        }
    }

    /// Writes sample words to $SHEET as SVG, each stroke its own colour.
    #[test]
    #[ignore]
    fn script_sheet() {
        let rows: Vec<String> = std::env::var("ROWS").map(|r| r.split('|').map(String::from).collect()).unwrap_or_else(|_| {
            ["abcdefghijklmnopqrstuvwxyz", "fox hunt today", "antenna building contest", "ham radio village", "minimum quiz jazz", "ABCDEFGHIJKLM", "NOPQRSTUVWXYZ", "Fox Hunt  K0HRV  Buffalo"].map(String::from).to_vec()
        });
        let font = StrokeFont::script();
        let k: f32 = std::env::var("SCALE").ok().and_then(|v| v.parse().ok()).unwrap_or(3.2);
        let cols = ["#3f3", "#3cf", "#fc3", "#f3f", "#fff", "#f93"];
        let pitch = 37.0 * k;
        let mut svg = format!(r##"<svg xmlns="http://www.w3.org/2000/svg" width="1500" height="{}"><rect width="100%" height="100%" fill="#111"/>"##, rows.len() as f32 * pitch + 20.0);
        for (r, row) in rows.iter().enumerate() {
            let (strokes, _) = font.layout(row);
            let base = 25.0 * k + r as f32 * pitch;
            for (i, s) in strokes.iter().enumerate() {
                let pts: Vec<String> = s.points.iter().map(|p| format!("{:.1},{:.1}", 15.0 + p.x * k, base - p.y * k)).collect();
                if pts.len() == 1 {
                    svg += &format!(r##"<circle cx="{}" r="2.5" fill="{}" cy="{}"/>"##, pts[0].split(',').next().unwrap(), cols[i % 6], pts[0].split(',').nth(1).unwrap());
                } else {
                    svg += &format!(r##"<polyline points="{}" fill="none" stroke="{}" stroke-width="1.6"/>"##, pts.join(" "), cols[i % 6]);
                }
            }
            println!("{row:?}: {} strokes", strokes.len());
        }
        svg += "</svg>";
        std::fs::write(std::env::var("SHEET").unwrap(), svg).unwrap();
    }
}

