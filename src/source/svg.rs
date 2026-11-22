//! SVG drawings: every visible path traced as a line, for logos and floorplans.

use std::path::Path;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde::Deserialize;
use usvg::tiny_skia_path::{PathSegment, Point};

use super::Source;
use crate::geom::{Drawing, Polyline, Vec2};

#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct SvgConfig {
    /// Fraction of the field the drawing's larger dimension spans (1.0 = edge to edge).
    pub fill: f32,
    /// Max deviation when flattening curves, as a fraction of the drawing's size.
    pub tolerance: f32,
}

impl Default for SvgConfig {
    fn default() -> Self {
        Self { fill: 0.9, tolerance: 0.002 }
    }
}

/// A static SVG: every visible path (stroke or fill outline) traced as a line,
/// curves flattened, centred and scaled to the field with aspect ratio kept.
pub struct SvgSource {
    name: String,
    drawing: Drawing,
}

impl SvgSource {
    pub fn load(path: &Path, cfg: &SvgConfig) -> Result<Self> {
        let data = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        let name = path.file_name().map_or("svg".into(), |n| n.to_string_lossy().into_owned());
        Self::from_data(&data, name, cfg)
    }

    pub fn from_data(data: &[u8], name: String, cfg: &SvgConfig) -> Result<Self> {
        let tree = usvg::Tree::from_data(data, &usvg::Options::default()).context("parsing SVG")?;
        let size = tree.size();
        let tol = cfg.tolerance * size.width().max(size.height());

        let mut paths = Vec::new();
        collect(tree.root(), tol, &mut paths);
        fit(&mut paths, cfg.fill).with_context(|| format!("{name}: no drawable paths"))?;
        Ok(Self { name, drawing: Drawing { paths } })
    }

    pub fn into_drawing(self) -> Drawing {
        self.drawing
    }
}

impl Source for SvgSource {
    fn name(&self) -> String {
        format!("svg:{}", self.name)
    }

    fn drawing(&mut self, _t: Duration) -> Drawing {
        self.drawing.clone()
    }

    fn is_static(&self) -> bool {
        true
    }
}

fn collect(group: &usvg::Group, tol: f32, out: &mut Vec<Polyline>) {
    for node in group.children() {
        match node {
            usvg::Node::Group(g) => collect(g, tol, out),
            usvg::Node::Path(p) if p.is_visible() => {
                if let Some(data) = p.data().clone().transform(p.abs_transform()) {
                    flatten(&data, tol, out);
                }
            }
            _ => {}
        }
    }
}

fn v(p: Point) -> Vec2 {
    Vec2::new(p.x, p.y)
}

fn flatten(path: &usvg::tiny_skia_path::Path, tol: f32, out: &mut Vec<Polyline>) {
    let mut cur: Vec<Vec2> = Vec::new();
    let finish_open = |cur: &mut Vec<Vec2>, out: &mut Vec<Polyline>| {
        if cur.len() > 1 {
            out.push(Polyline::open(std::mem::take(cur)));
        }
        cur.clear();
    };
    for seg in path.segments() {
        let last = cur.last().copied().unwrap_or(Vec2::ZERO);
        match seg {
            PathSegment::MoveTo(p) => {
                finish_open(&mut cur, out);
                cur.push(v(p));
            }
            PathSegment::LineTo(p) => cur.push(v(p)),
            PathSegment::QuadTo(c, p) => {
                let (c, p) = (v(c), v(p));
                let n = segments(0.25 * (last - c * 2.0 + p).len(), tol);
                for i in 1..=n {
                    let t = i as f32 / n as f32;
                    cur.push(last.lerp(c, t).lerp(c.lerp(p, t), t));
                }
            }
            PathSegment::CubicTo(c1, c2, p) => {
                let (c1, c2, p) = (v(c1), v(c2), v(p));
                let dd = (last - c1 * 2.0 + c2).len().max((c1 - c2 * 2.0 + p).len());
                let n = segments(0.75 * dd, tol);
                for i in 1..=n {
                    let t = i as f32 / n as f32;
                    let (a, b, c) = (last.lerp(c1, t), c1.lerp(c2, t), c2.lerp(p, t));
                    cur.push(a.lerp(b, t).lerp(b.lerp(c, t), t));
                }
            }
            PathSegment::Close => {
                let Some(&first) = cur.first() else { continue };
                if cur.len() > 1 && cur.last().unwrap().dist(first) < 1e-6 {
                    cur.pop();
                }
                if cur.len() > 1 {
                    out.push(Polyline::closed(std::mem::take(&mut cur)));
                }
                // A segment after Close without a MoveTo starts from the subpath start.
                cur = vec![first];
            }
        }
    }
    finish_open(&mut cur, out);
}

/// Wang's formula: segment count that keeps a Bezier within `tol` of its chords.
fn segments(k: f32, tol: f32) -> usize {
    ((k / tol.max(1e-9)).sqrt().ceil() as usize).clamp(1, 256)
}

/// Centres the paths, scales the larger dimension to `fill` of the field, flips y up.
fn fit(paths: &mut [Polyline], fill: f32) -> Result<()> {
    let mut lo = Vec2::new(f32::MAX, f32::MAX);
    let mut hi = Vec2::new(f32::MIN, f32::MIN);
    for p in paths.iter().flat_map(|p| &p.points) {
        lo = Vec2::new(lo.x.min(p.x), lo.y.min(p.y));
        hi = Vec2::new(hi.x.max(p.x), hi.y.max(p.y));
    }
    let span = (hi.x - lo.x).max(hi.y - lo.y);
    if paths.is_empty() || span <= 0.0 {
        bail!("drawing is empty or zero-size");
    }
    let centre = lo.lerp(hi, 0.5);
    let scale = 2.0 * fill / span;
    for p in paths.iter_mut().flat_map(|p| &mut p.points) {
        *p = Vec2::new((p.x - centre.x) * scale, -(p.y - centre.y) * scale);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(svg: &str) -> Drawing {
        SvgSource::from_data(svg.as_bytes(), "test".into(), &SvgConfig::default()).unwrap().drawing
    }

    #[test]
    fn rect_becomes_one_closed_square_filling_the_field() {
        let d = load(r#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100">
            <rect x="10" y="10" width="80" height="80" fill="none" stroke="black"/></svg>"#);
        assert_eq!(d.paths.len(), 1);
        assert!(d.paths[0].closed);
        assert_eq!(d.paths[0].points.len(), 4);
        for p in &d.paths[0].points {
            assert!((p.x.abs() - 0.9).abs() < 1e-4 && (p.y.abs() - 0.9).abs() < 1e-4, "{p:?}");
        }
    }

    #[test]
    fn y_is_flipped_and_aspect_kept() {
        // Wide line at the top of the document: should map to y > 0, spanning x fully.
        let d = load(r#"<svg xmlns="http://www.w3.org/2000/svg" width="200" height="100">
            <path d="M 0 0 L 200 0 M 100 0 L 100 50" stroke="black"/></svg>"#);
        assert_eq!(d.paths.len(), 2);
        let top = &d.paths[0].points;
        assert!((top[0].x + 0.9).abs() < 1e-4 && (top[1].x - 0.9).abs() < 1e-4);
        assert!(top[0].y > 0.0);
        let vertical = &d.paths[1].points;
        assert!((vertical[0].y - vertical[1].y - 0.45).abs() < 1e-4);
    }

    #[test]
    fn curves_are_flattened_within_tolerance() {
        let d = load(r#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100">
            <circle cx="50" cy="50" r="40" fill="none" stroke="black"/></svg>"#);
        assert_eq!(d.paths.len(), 1);
        let pts = &d.paths[0].points;
        assert!(pts.len() > 16);
        for p in pts {
            assert!((p.len() - 0.9).abs() < 0.01, "{}", p.len());
        }
    }

    #[test]
    fn group_transforms_apply() {
        let d = load(r#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100">
            <g transform="rotate(90 50 50)"><path d="M 10 50 L 90 50" stroke="black"/></g></svg>"#);
        let pts = &d.paths[0].points;
        assert!(pts[0].x.abs() < 1e-4 && pts[1].x.abs() < 1e-4, "{pts:?}");
    }
}
