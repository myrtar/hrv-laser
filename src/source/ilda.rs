//! ILDA image files (`.ild`): the laser world's own interchange format, a sequence of
//! frames of points. Formats 0, 1, 4 and 5 (3D/2D, indexed/true colour) are read; palettes
//! (format 2) are skipped, since this laser has one colour: a point is lit unless it's
//! blanked (or, in true colour, black).
//!
//! Points come back as strokes, not as the file's own point stream: the optimizer plans
//! the path again for this scanner, with its own dwell and blanking. The file's coordinates
//! are the scan field (±32767 edge to edge), kept as they are.

use std::path::Path;
use std::time::Duration;

use anyhow::{bail, Context, Result};

use super::Source;
use crate::geom::{Drawing, Polyline, Vec2};

/// Frames a second, when an item doesn't say: ILDA files carry no rate of their own.
pub const DEFAULT_FPS: f32 = 30.0;
/// Upload limits: enough for a long show, short of a file that would choke the planner.
pub const MAX_FRAMES: usize = 20_000;
pub const MAX_POINTS: usize = 2_000_000;

const STATUS_LAST: u8 = 0x80;
const STATUS_BLANK: u8 = 0x40;

/// Reads every frame of an ILDA file.
pub fn parse(data: &[u8]) -> Result<Vec<Drawing>> {
    let mut frames = Vec::new();
    let mut at = 0;
    let mut total_points = 0;
    loop {
        let h = data.get(at..at + 32).with_context(|| format!("file ends inside a header at byte {at}"))?;
        if &h[0..4] != b"ILDA" {
            bail!("no ILDA header at byte {at}: not an .ild file, or a damaged one");
        }
        let format = h[7];
        let records = u16::from_be_bytes([h[24], h[25]]) as usize;
        at += 32;
        // A header with no records ends the file.
        if records == 0 {
            break;
        }
        let size = match format {
            0 => 8,
            1 => 6,
            2 => 3,
            4 => 10,
            5 => 8,
            f => bail!("ILDA format {f} isn't supported (0, 1, 2, 4 and 5 are)"),
        };
        let body = data.get(at..at + records * size).with_context(|| format!("file ends inside a section at byte {at}"))?;
        at += records * size;
        if format == 2 {
            continue;
        }
        total_points += records;
        if total_points > MAX_POINTS || frames.len() >= MAX_FRAMES {
            bail!("too big for the laser (limit {MAX_FRAMES} frames, {MAX_POINTS} points)");
        }
        let points = body.chunks_exact(size).map(|r| {
            let xy = Vec2::new(i16::from_be_bytes([r[0], r[1]]) as f32 / 32767.0, i16::from_be_bytes([r[2], r[3]]) as f32 / 32767.0);
            // Status sits after z in the 3D formats.
            let status = r[if format == 0 || format == 4 { 6 } else { 4 }];
            let dark = match format {
                4 => r[7] == 0 && r[8] == 0 && r[9] == 0,
                5 => r[5] == 0 && r[6] == 0 && r[7] == 0,
                _ => false,
            };
            (xy, status & STATUS_BLANK == 0 && !dark, status & STATUS_LAST != 0)
        });
        frames.push(strokes(points));
        if at >= data.len() {
            break;
        }
    }
    if frames.is_empty() {
        bail!("no frames in the file");
    }
    Ok(frames)
}

/// ILDA draws a line *to* each lit point from the one before it, whatever that one was; a
/// blanked point ends the line. Repeats (the file's own dwell) are dropped, and a lit point
/// with nowhere to come from is a dot.
fn strokes(points: impl Iterator<Item = (Vec2, bool, bool)>) -> Drawing {
    let mut paths = Vec::new();
    let mut stroke: Vec<Vec2> = Vec::new();
    let mut prev: Option<Vec2> = None;
    let end = |stroke: &mut Vec<Vec2>, paths: &mut Vec<Polyline>| {
        match stroke.len() {
            0 => {}
            1 => {
                let p = stroke[0];
                paths.push(Polyline::open(vec![p - Vec2::new(0.002, 0.0), p + Vec2::new(0.002, 0.0)]));
            }
            _ => paths.push(Polyline::open(std::mem::take(stroke))),
        }
        stroke.clear();
    };
    for (p, lit, last) in points {
        if lit {
            if stroke.is_empty() {
                stroke.push(prev.unwrap_or(p));
            }
            if stroke.last().is_none_or(|q| q.dist(p) > 1e-4) {
                stroke.push(p);
            }
        } else {
            end(&mut stroke, &mut paths);
        }
        prev = Some(p);
        if last {
            break;
        }
    }
    end(&mut stroke, &mut paths);
    Drawing { paths }
}

/// An ILDA file playing its frames in a loop.
pub struct Ilda {
    name: String,
    frames: Vec<Drawing>,
    fps: f32,
}

impl Ilda {
    pub fn load(path: &Path, fps: f32) -> Result<Self> {
        let data = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        let name = path.file_name().map_or("ild".into(), |n| n.to_string_lossy().into_owned());
        let frames = parse(&data).with_context(|| format!("{name} isn't a usable ILDA file"))?;
        Ok(Self { name, frames, fps: if fps.is_finite() && fps > 0.0 { fps.clamp(1.0, 120.0) } else { DEFAULT_FPS } })
    }

    fn frame_at(&self, t: Duration) -> usize {
        (t.as_secs_f32() * self.fps) as usize % self.frames.len()
    }
}

impl Source for Ilda {
    fn name(&self) -> String {
        format!("ilda:{}", self.name)
    }

    fn drawing(&mut self, t: Duration) -> Drawing {
        self.frames[self.frame_at(t)].clone()
    }

    fn is_static(&self) -> bool {
        self.frames.len() == 1
    }

    /// One pass through the frames, for a playlist item left to finish on its own.
    fn duration(&self) -> Option<Duration> {
        (self.frames.len() > 1).then(|| Duration::from_secs_f64(self.frames.len() as f64 / self.fps as f64))
    }

    fn finished(&self, t: Duration) -> bool {
        self.duration().is_some_and(|d| t >= d)
    }

    /// A third of the way in: past any fade-in at the start.
    fn preview_time(&self) -> Option<Duration> {
        self.duration().map(|d| d / 3)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// An ILDA section: header, then `records` (already encoded).
    fn section(format: u8, records: &[Vec<u8>]) -> Vec<u8> {
        let mut out = b"ILDA\0\0\0".to_vec();
        out.push(format);
        out.extend_from_slice(b"frame   company ");
        out.extend_from_slice(&(records.len() as u16).to_be_bytes());
        out.extend_from_slice(&[0, 0, 0, 1, 0, 0]);
        records.iter().for_each(|r| out.extend_from_slice(r));
        out
    }

    fn pt5(x: i16, y: i16, blank: bool, last: bool, rgb: [u8; 3]) -> Vec<u8> {
        let mut r = x.to_be_bytes().to_vec();
        r.extend_from_slice(&y.to_be_bytes());
        r.push(if blank { STATUS_BLANK } else { 0 } | if last { STATUS_LAST } else { 0 });
        r.extend_from_slice(&[rgb[2], rgb[1], rgb[0]]);
        r
    }

    fn pt0(x: i16, y: i16, blank: bool, last: bool) -> Vec<u8> {
        let mut r = x.to_be_bytes().to_vec();
        r.extend_from_slice(&y.to_be_bytes());
        r.extend_from_slice(&0i16.to_be_bytes());
        r.push(if blank { STATUS_BLANK } else { 0 } | if last { STATUS_LAST } else { 0 });
        r.push(1);
        r
    }

    /// Two frames: a lit square (format 5, with a blanked move in and dwell repeats) and a
    /// dot plus a line (format 0), then a palette to skip and the closing header.
    pub(crate) fn sample() -> Vec<u8> {
        let g = [0, 255, 0];
        let mut f = section(5, &[
            pt5(-16384, -16384, true, false, g),
            pt5(-16384, -16384, false, false, g),
            pt5(16384, -16384, false, false, g),
            pt5(16384, -16384, false, false, g),
            pt5(16384, 16384, false, false, g),
            pt5(-16384, 16384, false, false, [0, 0, 0]),
            pt5(-16384, -16384, false, true, g),
        ]);
        f.extend(section(2, &[vec![255, 0, 0], vec![0, 255, 0]]));
        f.extend(section(0, &[
            pt0(0, 0, true, false),
            pt0(0, 0, false, false),
            pt0(8000, 0, true, false),
            pt0(20000, 0, false, false),
            pt0(20000, 10000, false, true),
        ]));
        f.extend(section(0, &[]));
        f
    }

    #[test]
    fn reads_frames_as_strokes_of_the_lit_points() {
        let frames = parse(&sample()).unwrap();
        assert_eq!(frames.len(), 2, "the palette is skipped and the empty header ends it");
        let half = 16384.0 / 32767.0;
        // Frame 1: blanked move in, dwell dropped, broken by the black point.
        let a = &frames[0].paths;
        assert_eq!(a.len(), 2, "{a:?}");
        assert_eq!(a[0].points, [Vec2::new(-half, -half), Vec2::new(half, -half), Vec2::new(half, half)]);
        assert_eq!(a[1].points, [Vec2::new(-half, half), Vec2::new(-half, -half)], "a line to a lit point starts at the point before it");
        // Frame 2: a dot at the centre, then a line that starts from the blanked point before it.
        let b = &frames[1].paths;
        assert_eq!(b.len(), 2);
        assert!(b[0].points.len() == 2 && b[0].points[0].dist(Vec2::ZERO) < 0.01, "a dot: {:?}", b[0]);
        assert!(b[1].points[0].dist(Vec2::new(8000.0 / 32767.0, 0.0)) < 1e-4 && b[1].points.len() == 3);
    }

    #[test]
    fn plays_its_frames_in_a_loop_and_finishes_after_one_pass() {
        let path = std::env::temp_dir().join(format!("hrv-ilda-{}.ild", std::process::id()));
        std::fs::write(&path, sample()).unwrap();
        let mut ild = Ilda::load(&path, 10.0).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(ild.drawing(Duration::from_millis(50)).paths.len(), 2);
        assert_ne!(ild.drawing(Duration::from_millis(50)), ild.drawing(Duration::from_millis(150)), "the next frame 0.1 s on");
        assert_eq!(ild.drawing(Duration::from_millis(50)), ild.drawing(Duration::from_millis(250)), "and round again");
        assert_eq!(ild.duration(), Some(Duration::from_millis(200)));
        assert!(!ild.finished(Duration::from_millis(150)) && ild.finished(Duration::from_millis(200)));
    }

    #[test]
    fn refuses_what_it_cant_read() {
        assert!(parse(b"not an ilda file at all, just some bytes here").is_err());
        assert!(parse(&sample()[..40]).is_err(), "cut short");
        let mut odd = sample();
        odd[7] = 3;
        assert!(parse(&odd).unwrap_err().to_string().contains("format 3"));
        assert!(parse(&section(0, &[])).is_err(), "no frames");
    }
}
