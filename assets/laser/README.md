# Laser font

A single-stroke font drawn for galvo scanning: capitals, digits and the ASCII symbols
(lowercase is drawn as capitals). Same cap height (21 units) and advance widths as Hershey
Roman Simplex, so text lays out the same in either font; it costs far fewer points to scan.

What makes it fast:

- **Few strokes.** Each stroke costs a blanked jump and dwell at both ends.
- **Curves as arcs, turning under the optimizer's corner angle.** No pauses on curves.
- **Straight lines where Hershey wobbles.** Fewer vertices.

## `laser.font`

One glyph per line, tab-separated: the character (`space` for a space), its advance
width, and its drawing as [SVG path data](https://www.w3.org/TR/SVG2/paths.html#PathData).
Lines starting with `//` are comments.

Each drawing is in the glyph's own box, SVG's way up: x from the pen position, y down
from the cap top, so the baseline is at y = 21 (descenders go below it). Paste one into
`<svg viewBox="0 0 ADVANCE 21"><path fill="none" stroke="black" d="..."/></svg>` to see it.

The commands are SVG's straight lines and arcs, absolute or relative: `M` (start a
stroke), `L`, `H`, `V`, `A` (an elliptical arc, unrotated) and `Z`. There are no curves
(`C`, `S`, `Q`, `T`): every curve is an arc, which the font reader draws with its own
vertex spacing, each turning just under the optimizer's 35° corner angle, so a curve
scans without pauses. An arc that carries on round the same ellipse is drawn as one, so a
full circle (which SVG needs in pieces) costs no more than an unbroken one. A dot is a
tiny line (`M 3.85 20.5 L 4.15 20.5`).

## License

Ours, under the project's [0BSD](../../LICENSE): use it for anything, no conditions.
