//! Content producers. Each source turns its input (SVG, text, test shapes, live show
//! data...) into a `Drawing` on demand; it never deals with points, timing or hardware.

pub mod anim;
pub mod cw;
pub mod fx;
pub mod ilda;
mod live;
pub mod pings;
pub mod api;
pub mod proprio;
pub mod radio;
mod svg;
pub mod test_pattern;
mod text;

pub use fx::{Effects, FxSource};
pub use live::{BoardStyle, BoardView, Countdown, Leaderboard, Order};
pub use svg::{SvgConfig, SvgSource};
pub use test_pattern::TestPattern;
pub use text::{block, Text, TextConfig};

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};

use crate::config::Config;
use crate::font::FontName;
use crate::geom::Drawing;
use crate::show::{Show, ShowStore};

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

    /// Called when it actually goes on air (playlist or take), not for previews.
    fn on_air(&mut self) {}

    /// The best moment for a still preview, when the content knows better than t = 0.
    fn preview_time(&self) -> Option<Duration> {
        None
    }

    /// How long it takes to finish on its own (one marquee pass, a whole board visit),
    /// for content that does.
    fn duration(&self) -> Option<Duration> {
        None
    }
}

/// What to show, as it arrives from any input (playlist item, web, command line).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Content {
    Pattern {
        name: String,
    },
    /// A file in the show's media folder, or a path (command line).
    Svg {
        file: String,
    },
    /// Static; `|` or a newline starts a new line. `height`: capital height (field units),
    /// default from `[text]`.
    Text {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        height: Option<f32>,
        /// Middle of the text, field units; unset = its top at the top of the field.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        y: Option<f32>,
        /// "hershey", "laser" or "script"; unset = `[text] font`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        font: Option<FontName>,
    },
    /// `height` as for text; `speed` in field units per second, default from `[text]`.
    Marquee {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        height: Option<f32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        speed: Option<f32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        y: Option<f32>,
        /// "hershey", "laser" or "script"; unset = `[text] font`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        font: Option<FontName>,
    },
    /// Counts down to an event's start, then its end, then shows `after_text`.
    Countdown {
        event: String,
        #[serde(default = "crate::show::default_after")]
        after_text: String,
        /// "hershey", "laser" or "script"; unset = `[text] font`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        font: Option<FontName>,
    },
    Leaderboard {
        board: String,
        #[serde(default = "default_per_page")]
        per_page: usize,
        #[serde(default = "default_page_seconds")]
        page_seconds: f32,
        /// Entries per visit; the next visit continues where this one stopped (0 = 5).
        #[serde(default)]
        per_visit: usize,
        #[serde(default)]
        style: BoardStyle,
        /// Ticker scroll speed, default `[text] ticker_speed`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        speed: Option<f32>,
        /// Best first, or by team name (each with its place).
        #[serde(default)]
        order: Order,
        /// "hershey", "laser" or "script"; unset = `[text] font`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        font: Option<FontName>,
    },
    /// The top few places of a board, the same ones every visit.
    Leaders {
        board: String,
        #[serde(default = "default_top")]
        top: usize,
        #[serde(default = "default_page_seconds")]
        page_seconds: f32,
        #[serde(default)]
        style: BoardStyle,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        speed: Option<f32>,
        /// "hershey", "laser" or "script"; unset = `[text] font`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        font: Option<FontName>,
    },
    /// Text keyed as Morse code: the keying signal scrolling by, letters under it.
    Cw {
        text: String,
        #[serde(default = "default_wpm")]
        wpm: f32,
        /// "hershey", "laser" or "script"; unset = `[text] font`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        font: Option<FontName>,
    },
    /// A map (an SVG floorplan) with marks on it, and pings every 1.5-2 s from its foxes
    /// and decoys (`pings`).
    Pings {
        file: String,
        /// What's on the map. Unset (an item with only `booth`): its booth, if it has one,
        /// and random pings.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        marks: Option<Vec<pings::Mark>>,
        /// A single booth mark, as items without `marks` have it. Read, but never written
        /// alongside `marks`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        booth: Option<pings::Booth>,
    },
    /// An animated scene; see `anim::NAMES`.
    Animation {
        name: String,
    },
    /// An ILDA (.ild) file's frames, in a loop at `fps` (media file or path).
    Ilda {
        file: String,
        #[serde(default = "default_fps")]
        fps: f32,
    },
    /// Draws an SVG (media file or path) progressively over `seconds`, then holds it.
    Trace {
        file: String,
        #[serde(default = "default_trace_seconds")]
        seconds: f32,
    },
    /// The self-check slide: the show's own health (`crate::health`). In the cycle for a
    /// while after startup, then it cuts in only when a check fires (`program`).
    Proprioception(crate::health::Checks),
    /// A channel the radio receiver watches (`crate::sdr`), drawn live.
    Radio(radio::RadioItem),
    /// Values from a web API's answer (`crate::fetch`), in lines of text.
    Api(api::ApiItem),
    /// In the main cycle: plays `count` items from a group, then the cycle carries on.
    /// The playlist resolves it; it's never drawn directly.
    Group {
        group: String,
        #[serde(default = "default_count")]
        count: usize,
    },
}

fn default_count() -> usize {
    1
}

fn default_wpm() -> f32 {
    cw::DEFAULT_WPM
}

fn default_fps() -> f32 {
    ilda::DEFAULT_FPS
}

fn default_trace_seconds() -> f32 {
    8.0
}

/// A media file name, or (from the command line) a path.
fn media_or_path(store: &ShowStore, file: &str) -> PathBuf {
    match store.media_path(file) {
        Ok(p) if p.exists() => p,
        _ => PathBuf::from(file),
    }
}

fn default_per_page() -> usize {
    // Two lines of small text redraw at ~20 Hz at 20K pps and flicker; one stays ~40 Hz.
    1
}

fn default_top() -> usize {
    live::DEFAULT_TOP
}

fn default_page_seconds() -> f32 {
    3.0
}

impl Content {
    /// How smoothed it's drawn unless its item says otherwise (see `optimizer::SMOOTHEST`).
    /// Pictures are drawn sharp: their corners are the picture, and they're drawn once a
    /// frame, not scrolled. A countdown's few digits draw fastest smoothed; a marquee, a lot
    /// of lettering on the move, half way. Animations: as sharp as 30 Hz allows each.
    pub fn default_smoothing(&self) -> f32 {
        match self {
            Content::Svg { .. } | Content::Trace { .. } => 0.0,
            // Never sped up: it measures the beam at its usual speed.
            Content::Pattern { name } if name.starts_with("corners") => 0.0,
            Content::Animation { name } => anim::smoothing(name),
            Content::Marquee { .. } => 0.5,
            Content::Api(a) if a.scroll => 0.5,
            _ => crate::optimizer::SMOOTHEST,
        }
    }

    pub fn text(text: impl Into<String>) -> Self {
        Self::Text { text: text.into(), height: None, y: None, font: None }
    }

    pub fn marquee(text: impl Into<String>) -> Self {
        Self::Marquee { text: text.into(), height: None, speed: None, y: None, font: None }
    }

    /// A leaderboard showing `per_visit` places a visit, everything else default.
    pub fn board(board: impl Into<String>, per_visit: usize) -> Self {
        Self::Leaderboard { board: board.into(), per_page: 1, page_seconds: 3.0, per_visit, style: BoardStyle::Auto, speed: None, order: Order::Rank, font: None }
    }

    /// The board's top `top` places, everything else default.
    pub fn leaders(board: impl Into<String>, top: usize) -> Self {
        Self::Leaders { board: board.into(), top, page_seconds: 3.0, style: BoardStyle::Auto, speed: None, font: None }
    }

    /// The media file this content draws from, if any.
    pub fn media_file(&self) -> Option<&str> {
        match self {
            Self::Svg { file } | Self::Trace { file, .. } | Self::Pings { file, .. } | Self::Ilda { file, .. } => Some(file),
            _ => None,
        }
    }

    /// The board a leaderboard or leaders item shows.
    pub fn board_id(&self) -> Option<&str> {
        match self {
            Self::Leaderboard { board, .. } | Self::Leaders { board, .. } => Some(board),
            _ => None,
        }
    }

    /// The font this item asks for, if it's a kind that draws text and has chosen one.
    pub fn font(&self) -> Option<FontName> {
        match self {
            Self::Text { font, .. }
            | Self::Marquee { font, .. }
            | Self::Countdown { font, .. }
            | Self::Leaderboard { font, .. }
            | Self::Leaders { font, .. }
            | Self::Cw { font, .. } => *font,
            Self::Api(a) => a.font,
            _ => None,
        }
    }

    /// The text settings this content draws with: `[text]` with its own overrides.
    pub fn text_config(&self, cfg: &TextConfig) -> TextConfig {
        let mut c = cfg.clone();
        if let Some(f) = self.font() {
            c.font = f;
        }
        match self {
            Self::Text { height, .. } => c.height = height.unwrap_or(c.height),
            Self::Marquee { height, speed, .. } => {
                c.height = height.unwrap_or(c.height);
                c.speed = speed.unwrap_or(c.speed);
            }
            Self::Leaderboard { speed, .. } | Self::Leaders { speed, .. } => c.ticker_speed = speed.unwrap_or(c.ticker_speed),
            _ => {}
        }
        c
    }

    /// A map's marks (an item with only `booth` reads as that and random pings); empty for
    /// anything else.
    pub fn marks(&self) -> Vec<pings::Mark> {
        match self {
            Self::Pings { marks: Some(m), .. } => m.clone(),
            Self::Pings { marks: None, booth, .. } => pings::legacy_marks(*booth),
            _ => Vec::new(),
        }
    }

    pub fn build(&self, cfg: &Config, store: &Arc<ShowStore>) -> Result<Box<dyn Source>> {
        Ok(match self {
            Self::Pattern { name } => Box::new(TestPattern::parse(name)?),
            Self::Svg { file } => Box::new(SvgSource::load(&media_or_path(store, file), &cfg.svg)?),
            Self::Animation { name } => anim::build(name)?,
            Self::Ilda { file, fps } => Box::new(ilda::Ilda::load(&media_or_path(store, file), *fps)?),
            Self::Cw { text, wpm, .. } => Box::new(cw::Cw::new(text, *wpm, self.text_config(&cfg.text).font)),
            Self::Pings { file, .. } => {
                let map = SvgSource::load(&media_or_path(store, file), &cfg.svg)?;
                Box::new(pings::Pings::new(file.clone(), map.into_drawing(), &self.marks())?)
            }
            Self::Trace { file, seconds } => {
                let svg = SvgSource::load(&media_or_path(store, file), &cfg.svg)?;
                Box::new(anim::Trace::new(file.clone(), svg.into_drawing(), *seconds))
            }
            Self::Text { text, y, .. } => Box::new(Text::new(text, false, &self.text_config(&cfg.text)).placed(*y)),
            Self::Marquee { text, y, .. } => Box::new(Text::new(text, true, &self.text_config(&cfg.text)).placed(*y)),
            Self::Countdown { event, after_text, .. } => {
                if store.read().event(event).is_none() {
                    bail!("no event {event:?}");
                }
                Box::new(Countdown::new(store.clone(), event, after_text, &self.text_config(&cfg.text)))
            }
            Self::Leaderboard { board, per_page, page_seconds, per_visit, style, order, .. } => {
                if store.read().board(board).is_none() {
                    bail!("no board {board:?}");
                }
                let view = BoardView { per_page: *per_page, page_seconds: *page_seconds, per_visit: *per_visit, style: *style, order: *order, top: 0 };
                Box::new(Leaderboard::new(store.clone(), board, view, &self.text_config(&cfg.text)))
            }
            Self::Leaders { board, top, page_seconds, style, .. } => {
                if store.read().board(board).is_none() {
                    bail!("no board {board:?}");
                }
                let view = BoardView { per_page: 1, page_seconds: *page_seconds, per_visit: 0, style: *style, order: Order::Rank, top: (*top).max(1) };
                Box::new(Leaderboard::new(store.clone(), board, view, &self.text_config(&cfg.text)))
            }
            Self::Proprioception(checks) => {
                Box::new(proprio::SelfCheck::new(checks, proprio::Mode::Baseline, crate::health::get(), &cfg.text))
            }
            Self::Radio(r) => Box::new(radio::Radio::new(r, crate::sdr::get()).with_show(store.clone())),
            Self::Api(a) => Box::new(api::Api::new(a, crate::fetch::get(), &self.text_config(&cfg.text))),
            Self::Group { group, .. } => bail!("group {group:?} plays from the playlist; take one of its items instead"),
        })
    }

    /// Short description for the UI and logs.
    pub fn label(&self, show: &Show) -> String {
        match self {
            Self::Pattern { name } => format!("pattern {name}"),
            Self::Svg { file } => file.clone(),
            Self::Animation { name } => format!("animation {name}"),
            Self::Ilda { file, .. } => file.clone(),
            Self::Cw { text, wpm, .. } => format!("CW {wpm:.0} wpm: {text}"),
            Self::Pings { file, .. } => {
                let marks = self.marks();
                let n = |k: pings::Marker| marks.iter().filter(|m| m.on && m.marker == k).count();
                let mut parts = Vec::new();
                for (k, one, many) in [(pings::Marker::Fox, "fox", "foxes"), (pings::Marker::Decoy, "decoy", "decoys")] {
                    match n(k) {
                        0 => {}
                        1 => parts.push(format!("1 {one}")),
                        c => parts.push(format!("{c} {many}")),
                    }
                }
                if n(pings::Marker::Shield) + n(pings::Marker::Dot) > 0 {
                    parts.push("booth".into());
                }
                if parts.is_empty() { format!("map {file}") } else { format!("pings on {file}: {}", parts.join(", ")) }
            }
            Self::Trace { file, .. } => format!("trace {file}"),
            Self::Text { text, .. } | Self::Marquee { text, .. } => text.replace('\n', " | "),
            Self::Countdown { event, .. } => {
                format!("countdown: {}", show.event(event).map_or(event.as_str(), |e| e.name.as_str()))
            }
            Self::Leaderboard { board, order, .. } => {
                let by = if *order == Order::Alpha { "A-Z" } else { "by rank" };
                format!("participants ({by}): {}", show.board(board).map_or(board.as_str(), |b| b.title.as_str()))
            }
            Self::Leaders { board, top, .. } => {
                format!("top {top}: {}", show.board(board).map_or(board.as_str(), |b| b.title.as_str()))
            }
            Self::Proprioception(_) => "self-check".into(),
            Self::Radio(r) => match r.scan.as_ref().and_then(|g| show.group(g)) {
                Some(g) => format!("radio: strongest of {}", g.name),
                None => format!("radio {}", r.title()),
            },
            Self::Api(a) => a.title(),
            Self::Group { group, count } => {
                let name = show.group(group).map_or(group.as_str(), |g| g.name.as_str());
                if *count > 1 { format!("group: {name} ×{count}") } else { format!("group: {name}") }
            }
        }
    }

    /// Content that refers to show data the show doesn't have can't play.
    pub fn playable(&self, show: &Show) -> bool {
        match self {
            Self::Countdown { event, .. } => show.event(event).is_some(),
            Self::Leaderboard { board, .. } | Self::Leaders { board, .. } => show.board(board).is_some(),
            Self::Group { group, .. } => show.group(group).is_some_and(|g| !g.playable(show).is_empty()),
            _ => true,
        }
    }

    /// A representative still: a marquee with its window full, a board on its first page of scores.
    pub fn for_preview(&self, text: &TextConfig) -> (Content, Duration) {
        match self {
            Self::Marquee { .. } => {
                let t = self.text_config(text);
                (self.clone(), Duration::from_secs_f32(2.0 * t.window / t.speed.max(0.01)))
            }
            Self::Api(a) if a.scroll => {
                let t = self.text_config(text);
                (self.clone(), Duration::from_secs_f32(2.0 * t.window / t.speed.max(0.01)))
            }
            Self::Leaderboard { page_seconds, .. } | Self::Leaders { page_seconds, .. } => {
                (self.clone(), Duration::from_secs_f32(page_seconds * 1.01))
            }
            // Mostly drawn: shows what it is and that it's a trace.
            Self::Trace { seconds, .. } => (self.clone(), Duration::from_secs_f32(seconds * 0.7)),
            Self::Animation { .. } => (self.clone(), Duration::from_secs_f32(2.3)),
            _ => (self.clone(), Duration::ZERO),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_items_font_choice_reaches_the_drawing_and_defaults_to_the_configs() {
        let item: Content = serde_json::from_str(r#"{"kind":"text","text":"50% @","font":"laser"}"#).unwrap();
        assert_eq!(item.font(), Some(FontName::Laser));
        let plain: Content = serde_json::from_str(r#"{"kind":"text","text":"50% @"}"#).unwrap();
        assert_eq!(plain.font(), None);
        assert!(!serde_json::to_string(&plain).unwrap().contains("font"), "unset stays out of show.json");
        let cfg = TextConfig::default();
        assert_eq!(item.text_config(&cfg).font, FontName::Laser);
        assert_eq!(plain.text_config(&cfg).font, cfg.font, "no choice: the config's font");
        let laser_cfg = TextConfig { font: FontName::Laser, ..cfg.clone() };
        assert_eq!(plain.text_config(&laser_cfg).font, FontName::Laser);
        // The two fonts really draw differently.
        let draw = |c: &TextConfig| text::block(&["50% @"], c);
        assert_ne!(draw(&item.text_config(&cfg)), draw(&plain.text_config(&cfg)));
        for kind in [
            r#"{"kind":"marquee","text":"A","font":"laser"}"#,
            r#"{"kind":"cw","text":"A","font":"laser"}"#,
            r#"{"kind":"countdown","event":"e","font":"laser"}"#,
            r#"{"kind":"leaders","board":"b","font":"laser"}"#,
            r#"{"kind":"leaderboard","board":"b","font":"laser"}"#,
        ] {
            assert_eq!(serde_json::from_str::<Content>(kind).unwrap().font(), Some(FontName::Laser), "{kind}");
        }
    }

    #[test]
    fn a_self_check_reads_with_defaults_and_keeps_its_settings() {
        let c: Content = serde_json::from_str(r#"{"kind":"proprioception"}"#).unwrap();
        assert_eq!(c, Content::Proprioception(Default::default()));
        let c: Content = serde_json::from_str(r#"{"kind":"proprioception","feed_minutes":15,"network":"wifi"}"#).unwrap();
        let json = serde_json::to_string(&c).unwrap();
        assert!(json.starts_with(r#"{"kind":"proprioception","#) && json.contains(r#""feed_minutes":15"#), "{json}");
        assert_eq!(serde_json::from_str::<Content>(&json).unwrap(), c);
    }

    #[test]
    fn content_json_is_tagged_and_defaults_fill_in() {
        let c: Content = serde_json::from_str(r#"{"kind":"leaderboard","board":"b"}"#).unwrap();
        assert_eq!(c, Content::Leaderboard { board: "b".into(), per_page: 1, page_seconds: 3.0, per_visit: 0, style: BoardStyle::Auto, speed: None, order: Order::Rank, font: None });
        let c: Content = serde_json::from_str(r#"{"kind":"leaders","board":"b"}"#).unwrap();
        assert_eq!(c, Content::leaders("b", 3));
        let c: Content = serde_json::from_str(r#"{"kind":"countdown","event":"e"}"#).unwrap();
        assert_eq!(c, Content::Countdown { event: "e".into(), after_text: "COMPLETE".into(), font: None });
        assert_eq!(serde_json::to_string(&Content::text("HI")).unwrap(), r#"{"kind":"text","text":"HI"}"#, "unset looks are left out");
        let m: Content = serde_json::from_str(r#"{"kind":"marquee","text":"GO","speed":1.5}"#).unwrap();
        let cfg = TextConfig::default();
        let look = m.text_config(&cfg);
        assert_eq!((look.speed, look.height), (1.5, cfg.height), "own speed, default height");
    }
}
