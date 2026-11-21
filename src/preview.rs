//! Offline frame inspection: renders a frame to SVG so the optimizer can be tuned
//! without hardware. Lit path in green, blanked travel dashed grey, one dot per point.

use std::fmt::Write;

use crate::frame::Frame;

pub fn frame_to_svg(frame: &Frame) -> String {
    let px = |v: f32| (v + 1.0) * 500.0;
    let py = |v: f32| (1.0 - v) * 500.0;
    let mut s = String::from(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"-20 -20 1040 1040\">\n\
         <rect x=\"-20\" y=\"-20\" width=\"1040\" height=\"1040\" fill=\"#111\"/>\n\
         <rect x=\"0\" y=\"0\" width=\"1000\" height=\"1000\" fill=\"none\" stroke=\"#333\"/>\n",
    );
    let n = frame.len();
    for i in 0..n {
        let (a, b) = (frame[i], frame[(i + 1) % n]);
        let style = if a.is_lit() && b.is_lit() {
            format!("stroke=\"#36ff00\" stroke-opacity=\"{:.2}\" stroke-width=\"3\"", a.intensity.min(b.intensity))
        } else {
            "stroke=\"#777\" stroke-width=\"1\" stroke-dasharray=\"4 4\"".to_string()
        };
        let _ = writeln!(
            s,
            "<line x1=\"{:.1}\" y1=\"{:.1}\" x2=\"{:.1}\" y2=\"{:.1}\" {style}/>",
            px(a.pos.x), py(a.pos.y), px(b.pos.x), py(b.pos.y)
        );
    }
    for p in frame {
        let fill = if p.is_lit() { "#fff" } else { "#f55" };
        let _ = writeln!(s, "<circle cx=\"{:.1}\" cy=\"{:.1}\" r=\"2.5\" fill=\"{fill}\"/>", px(p.pos.x), py(p.pos.y));
    }
    s.push_str("</svg>\n");
    s
}
