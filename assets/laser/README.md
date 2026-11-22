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
width, and its drawing. Lines starting with `//` are comments. Units are y up from the
baseline and x from the pen.

| Command | Meaning |
|---|---|
| `M x y` | start a stroke |
| `L x y …` | lines to each point |
| `A cx cy rx ry from to` | elliptical arc, degrees, counterclockwise when `to` > `from` |
| `D x y` | a dot (a tiny stroke) |
| `~c` | glyph `c`, mirrored left to right |
| `@c` | glyph `c`, turned half round |

## License

Ours, under the project's [0BSD](../../LICENSE): use it for anything, no conditions.
