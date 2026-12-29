//! Sources that draw live show data: event countdowns and leaderboards. They read the
//! show store on every frame, so edits (new times, new scores) appear immediately.

use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::text::{block, Text, TextConfig};
use super::Source;
use crate::font::{StrokeFont, CAP_HEIGHT};
use crate::geom::{Drawing, Polyline, Vec2};
use crate::show::{Phase, ShowStore};

/// Re-lays-out text only when the lines change.
#[derive(Default)]
pub(super) struct BlockCache {
    lines: Vec<String>,
    drawing: Drawing,
}

impl BlockCache {
    pub(super) fn get(&mut self, lines: Vec<String>, cfg: &TextConfig) -> Drawing {
        if lines != self.lines || self.drawing.paths.is_empty() {
            let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
            self.drawing = Drawing { paths: block(&refs, cfg) };
            self.lines = lines;
        }
        self.drawing.clone()
    }
}

/// `1:02:03`, `4:05`, or `2D 01:02:03`.
pub fn clock(d: Duration) -> String {
    let s = d.as_secs();
    let (days, h, m, sec) = (s / 86_400, s / 3600 % 24, s / 60 % 60, s % 60);
    if days > 0 {
        format!("{days}D {h:02}:{m:02}:{sec:02}")
    } else if h > 0 {
        format!("{h}:{m:02}:{sec:02}")
    } else {
        format!("{m}:{sec:02}")
    }
}

/// Before the event: name and time to start. During: "LIVE" and time to end. After: a message.
pub struct Countdown {
    store: Arc<ShowStore>,
    event: String,
    after_text: String,
    cfg: TextConfig,
    cache: BlockCache,
}

impl Countdown {
    pub fn new(store: Arc<ShowStore>, event: &str, after_text: &str, cfg: &TextConfig) -> Self {
        Self { store, event: event.into(), after_text: after_text.into(), cfg: cfg.clone(), cache: BlockCache::default() }
    }

    pub fn lines(&self) -> Vec<String> {
        let show = self.store.read();
        let Some(e) = show.event(&self.event) else {
            return vec![format!("NO EVENT {}", self.event.to_uppercase())];
        };
        // Round up so the clock reads 0:00 only at the moment itself.
        let (phase, left) = e.phase_now();
        let left = Duration::from_secs(left.as_secs() + u64::from(left.subsec_nanos() > 0));
        match phase {
            Phase::Before => vec![e.name.clone(), format!("IN {}", clock(left))],
            Phase::During => vec![format!("{} LIVE", e.name), format!("ENDS {}", clock(left))],
            Phase::After => vec![e.name.clone(), self.after_text.clone()],
        }
    }
}

impl Source for Countdown {
    fn name(&self) -> String {
        format!("countdown:{}", self.event)
    }

    fn drawing(&mut self, _t: Duration) -> Drawing {
        let lines = self.lines();
        self.cache.get(lines, &self.cfg)
    }
}

/// How a board shows its entries.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BoardStyle {
    /// Pages, unless a line would be too small to read: then the ticker.
    #[default]
    Auto,
    /// Entries `per_page` lines at a time, shrunk to fit.
    Pages,
    /// The visit's entries scroll by once, full size, like a sports ticker.
    Ticker,
}

/// The order everyone is listed in on a participants board.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Order {
    /// Best first.
    #[default]
    Rank,
    /// By team name, each with its place, so teams can find themselves.
    Alpha,
}

/// Places per visit when none is set: a visit should be a short look, not the whole board.
pub const DEFAULT_PER_VISIT: usize = 5;
pub const DEFAULT_TOP: usize = 3;

#[derive(Clone, Copy, Debug)]
pub struct BoardView {
    pub per_page: usize,
    pub page_seconds: f32,
    /// Entries per visit, continuing from the last visit next time (0 = DEFAULT_PER_VISIT).
    pub per_visit: usize,
    pub style: BoardStyle,
    pub order: Order,
    /// Only the first `top` places, every visit (a leaders board); 0 = everyone, in visits.
    pub top: usize,
}

/// A title page, then this visit's entries: as pages, or scrolling by as a ticker.
pub struct Leaderboard {
    store: Arc<ShowStore>,
    board: String,
    view: BoardView,
    cfg: TextConfig,
    cache: BlockCache,
    /// Position in the ranking where this visit starts.
    start: usize,
    /// Chosen on the first frame and fixed for the visit, so a score update can't make
    /// the ticker jump mid-scroll.
    ticker: Option<Option<Ticker>>,
}

/// One place on a board: "40" / "TEAM TRASH(L)PANDA" / "9959" (+ the board's unit).
struct Place {
    rank: usize,
    name: String,
    score: String,
}

/// Where the k-th of `slots` places sits: evenly from the top of the field (first) to the
/// bottom (last), for text with capitals `height` tall.
fn row_y(k: usize, slots: usize, height: f32) -> f32 {
    let top = 0.95 - height / 2.0;
    if slots <= 1 {
        return top;
    }
    top - (2.0 * top) * k.min(slots - 1) as f32 / (slots - 1) as f32
}

/// Moves a drawing so its middle is at `y`, kept inside the field.
fn centred_at(mut d: Drawing, y: f32) -> Drawing {
    let mut ys = d.paths.iter().flat_map(|p| &p.points).map(|p| p.y);
    let Some(first) = ys.next() else { return d };
    let (lo, hi) = ys.fold((first, first), |(lo, hi), y| (lo.min(y), hi.max(y)));
    let dy = (y - (lo + hi) / 2.0).clamp(-0.95 - lo, 0.95 - hi);
    for p in d.paths.iter_mut().flat_map(|p| &mut p.points) {
        p.y += dy;
    }
    d
}

/// The visit's places one at a time, each on its own row (first at the top, last at the
/// bottom): the place number fixed at the left, the team name and score scrolling past
/// beside it.
struct Ticker {
    entries: Vec<TickerEntry>,
    /// Time for a name to fill the scrolling span (for previews).
    fill_seconds: f32,
}

struct TickerEntry {
    rank: Vec<Polyline>,
    text: Text,
    seconds: f32,
}

impl Ticker {
    /// Scrolls at 75 % of the normal text height: still big on the wall, a quarter
    /// quicker to get through.
    fn new(places: &[Place], slots: usize, cfg: &TextConfig) -> Self {
        let tcfg = TextConfig { height: cfg.height * 0.75, speed: cfg.ticker_speed, ..cfg.clone() };
        let scale = tcfg.height / CAP_HEIGHT;
        let font = StrokeFont::named(tcfg.font);
        let labels: Vec<(Vec<Polyline>, f32)> = places.iter().map(|p| font.layout(&p.rank.to_string())).collect();
        // A column as wide as the widest number this visit, numbers flush left in it.
        let gap = tcfg.height * 0.4;
        let inked = |strokes: &[Polyline]| {
            let xs = strokes.iter().flat_map(|s| &s.points).map(|q| q.x);
            xs.clone().fold(f32::MIN, f32::max) - xs.fold(f32::MAX, f32::min)
        };
        let column = labels.iter().map(|(s, _)| inked(s) * scale).fold(0.0, f32::max) + gap;
        let (left, right) = (-cfg.window + column, cfg.window);
        let entries = places
            .iter()
            .zip(labels)
            .enumerate()
            .map(|(k, (p, (strokes, _)))| {
                let y = row_y(k, slots, tcfg.height);
                // Flush left by the ink, not the glyph box: "1" has a wide margin of its own.
                let ink = strokes.iter().flat_map(|s| &s.points).map(|q| q.x).fold(f32::MAX, f32::min);
                let rank = strokes
                    .into_iter()
                    .map(|mut s| {
                        for q in &mut s.points {
                            *q = Vec2::new(-cfg.window + (q.x - ink) * scale, (q.y - CAP_HEIGHT / 2.0) * scale + y);
                        }
                        s
                    })
                    .collect();
                let text = Text::marquee_between(&format!("{}  {}", p.name, p.score), &tcfg, left, right).shifted(y);
                let seconds = text.pass_seconds();
                TickerEntry { rank, text, seconds }
            })
            .collect();
        Self { entries, fill_seconds: (right - left) / tcfg.speed.max(0.01) }
    }

    fn seconds(&self) -> f32 {
        self.entries.iter().map(|e| e.seconds).sum()
    }

    fn drawing(&mut self, mut t: f32) -> Drawing {
        for e in &mut self.entries {
            if t < e.seconds {
                let mut d = e.text.drawing(Duration::from_secs_f32(t));
                d.paths.extend(e.rank.iter().cloned());
                return d;
            }
            t -= e.seconds;
        }
        Drawing::default()
    }
}

impl Leaderboard {
    pub fn new(store: Arc<ShowStore>, board: &str, view: BoardView, cfg: &TextConfig) -> Self {
        let per_visit = match (view.top, view.per_visit) {
            (0, 0) => DEFAULT_PER_VISIT,
            (0, n) => n,
            _ => 0,
        };
        let view = BoardView { per_page: view.per_page.max(1), page_seconds: view.page_seconds.max(0.5), per_visit, ..view };
        let mut lb = Self { store, board: board.into(), view, cfg: cfg.clone(), cache: BlockCache::default(), start: 0, ticker: None };
        // Until it goes on air (previews), show the window that's coming up.
        lb.start = lb.store.peek_window(&lb.window_key());
        lb
    }

    /// Rank and name orders of the same board each keep their own place in the rotation.
    fn window_key(&self) -> String {
        format!("{}:{:?}", self.board, self.view.order)
    }

    /// The title line and this visit's entry lines, as shown on pages.
    pub fn lines(&self) -> (String, Vec<String>) {
        let (title, places) = self.places();
        (title, places.iter().map(|p| format!("{} {}  {}", p.rank, p.name, p.score)).collect())
    }

    fn places(&self) -> (String, Vec<Place>) {
        let show = self.store.read();
        let Some(b) = show.board(&self.board) else {
            return (format!("NO BOARD {}", self.board.to_uppercase()), Vec::new());
        };
        let mut ranked = b.ranked();
        if self.view.top > 0 {
            ranked.truncate(self.view.top);
            let places = ranked.iter().map(|(rank, e)| Place { rank: *rank, name: e.name.clone(), score: format!("{}{}", score(e.score), b.unit) });
            return (format!("{} LEADERS", b.title), places.collect());
        }
        if self.view.order == Order::Alpha {
            ranked.sort_by_cached_key(|(_, e)| e.name.to_lowercase());
        }
        let total = ranked.len();
        let windowed = self.view.per_visit > 0 && total > self.view.per_visit;
        let (from, to) = if windowed {
            let from = if self.start < total { self.start } else { 0 };
            (from, (from + self.view.per_visit).min(total))
        } else {
            (0, total)
        };
        let title = match self.view.order {
            _ if !windowed => b.title.clone(),
            Order::Rank => format!("{} {}-{}", b.title, from + 1, to),
            // Initials of the first and last names shown: "A-F".
            Order::Alpha => {
                let initial = |i: usize| ranked[i].1.name.chars().next().map_or(' ', |c| c.to_ascii_uppercase());
                let (a, z) = (initial(from), initial(to - 1));
                if a == z { format!("{} {a}", b.title) } else { format!("{} {a}-{z}", b.title) }
            }
        };
        let places = ranked[from..to]
            .iter()
            .map(|(rank, e)| Place { rank: *rank, name: e.name.clone(), score: format!("{}{}", score(e.score), b.unit) })
            .collect();
        (title, places)
    }

    pub fn pages(&self) -> Vec<Vec<String>> {
        let (title, lines) = self.lines();
        let mut pages = vec![vec![title]];
        if lines.is_empty() {
            pages.push(vec!["NO SCORES YET".into()]);
        }
        pages.extend(lines.chunks(self.view.per_page).map(<[String]>::to_vec));
        pages
    }

    fn wants_ticker(&self, lines: &[String]) -> bool {
        match self.view.style {
            BoardStyle::Pages => false,
            BoardStyle::Ticker => !lines.is_empty(),
            BoardStyle::Auto => lines.iter().any(|l| !readable_static(l, &self.cfg)),
        }
    }

    /// The ticker for this visit, if the style (or long names) call for one.
    fn plan_ticker(&self) -> Option<Ticker> {
        let (_, places) = self.places();
        let (_, lines) = self.lines();
        self.wants_ticker(&lines).then(|| Ticker::new(&places, self.slots(places.len()), &self.cfg))
    }

    /// Rows in a visit: places per visit (a short last visit fills the top rows), or all.
    fn slots(&self, shown: usize) -> usize {
        if self.view.per_visit > 0 { self.view.per_visit } else { shown.max(1) }
    }
}

/// Whether a line shown still (shrunk to fit the width) keeps its capitals at least
/// `min_height` tall; if not, it should scroll instead.
pub fn readable_static(line: &str, cfg: &TextConfig) -> bool {
    let (_, units) = StrokeFont::named(cfg.font).layout(line);
    let full = units * cfg.height / CAP_HEIGHT;
    let shrink = if full > 2.0 * cfg.window { 2.0 * cfg.window / full } else { 1.0 };
    cfg.height * shrink >= cfg.min_height
}

/// Whole numbers without decimals, others to two places without trailing zeros.
fn score(s: f64) -> String {
    if s.fract() == 0.0 && s.abs() < 1e15 {
        format!("{}", s as i64)
    } else {
        let t = format!("{s:.2}");
        t.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

impl Source for Leaderboard {
    fn name(&self) -> String {
        format!("leaderboard:{}", self.board)
    }

    /// Claims the next window of entries, so the following visit continues from there.
    fn on_air(&mut self) {
        let total = self.store.read().board(&self.board).map_or(0, |b| b.entries.len());
        if self.view.per_visit > 0 && total > self.view.per_visit {
            self.start = self.store.next_window(&self.window_key(), self.view.per_visit, total);
        }
        self.ticker = None;
    }

    fn drawing(&mut self, t: Duration) -> Drawing {
        let secs = t.as_secs_f32();
        if self.ticker.is_none() {
            self.ticker = Some(self.plan_ticker());
        }
        if let Some(Some(ticker)) = &mut self.ticker {
            if secs >= self.view.page_seconds {
                return ticker.drawing(secs - self.view.page_seconds);
            }
            let title = self.lines().0;
            return centred_at(self.cache.get(vec![title], &self.cfg), 1.0);
        }
        let mut pages = self.pages();
        let page = (secs / self.view.page_seconds) as usize % pages.len();
        let rows = (pages.len() - 1).max(1);
        let lines = pages.swap_remove(page);
        let d = self.cache.get(lines, &self.cfg);
        // Title at the top; one place per page: each on its own row, top to bottom.
        if page == 0 {
            centred_at(d, 1.0)
        } else if self.view.per_page == 1 {
            centred_at(d, row_y(page - 1, self.slots(rows), self.cfg.height))
        } else {
            d
        }
    }

    fn finished(&self, t: Duration) -> bool {
        self.duration().is_some_and(|d| t >= d)
    }

    /// Title page, then the ticker's one pass or the pages. Before the first frame (a
    /// preview) it's worked out from the board as it stands.
    fn duration(&self) -> Option<Duration> {
        let pages = || self.view.page_seconds * (self.pages().len() - 1) as f32;
        let after_title = match &self.ticker {
            Some(Some(ticker)) => ticker.seconds(),
            Some(None) => pages(),
            None => self.plan_ticker().map_or_else(pages, |t| t.seconds()),
        };
        Some(Duration::from_secs_f32(self.view.page_seconds + after_title))
    }

    /// Ticker: once the first name fills its span. Pages: the first page of entries.
    fn preview_time(&self) -> Option<Duration> {
        let after_title = self.plan_ticker().map_or(0.01, |t| t.fill_seconds);
        Some(Duration::from_secs_f32(self.view.page_seconds + after_title))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::show::{Board, Entry, Event};

    fn store() -> (Arc<ShowStore>, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("hrv-live-test-{}-{:?}", std::process::id(), std::thread::current().id()));
        let _ = std::fs::remove_dir_all(&dir);
        (ShowStore::open(&dir).unwrap(), dir)
    }

    #[test]
    fn clock_formats() {
        assert_eq!(clock(Duration::from_secs(65)), "1:05");
        assert_eq!(clock(Duration::from_secs(3723)), "1:02:03");
        assert_eq!(clock(Duration::from_secs(2 * 86_400 + 3723)), "2D 01:02:03");
        assert_eq!(score(12.0), "12");
        assert_eq!(score(12.5), "12.5");
        assert_eq!(score(1.23456), "1.23");
    }

    #[test]
    fn countdown_follows_event_phase() {
        let (store, dir) = store();
        let now = chrono::Utc::now().naive_utc();
        let set = |start: i64, end: i64| {
            store
                .update(|s| {
                    s.events = vec![Event {
                        id: "e".into(),
                        name: "FOX HUNT".into(),
                        start: now + chrono::Duration::seconds(start),
                        end: now + chrono::Duration::seconds(end),
                        beacon: None,
                    }];
                    Ok(())
                })
                .unwrap()
        };
        let c = Countdown::new(store.clone(), "e", "RESULTS SOON", &TextConfig::default());
        set(3600, 7200);
        let l = c.lines();
        assert_eq!(l[0], "FOX HUNT");
        assert!(l[1] == "IN 1:00:00" || l[1] == "IN 59:59", "{l:?}");
        set(-60, 120);
        assert_eq!(c.lines()[0], "FOX HUNT LIVE");
        assert!(c.lines()[1].starts_with("ENDS 2:0") || c.lines()[1].starts_with("ENDS 1:5"));
        set(-120, -60);
        assert_eq!(c.lines(), ["FOX HUNT", "RESULTS SOON"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn board_store(names: &[(&str, f64)]) -> (Arc<ShowStore>, std::path::PathBuf) {
        let (store, dir) = store();
        let entries = names.iter().map(|&(n, s)| Entry { name: n.into(), score: s }).collect();
        store
            .update(|s| {
                s.boards = vec![Board { id: "b".into(), title: "SCORES".into(), ascending: false, unit: " PTS".into(), entries, feed: None }];
                Ok(())
            })
            .unwrap();
        (store, dir)
    }

    fn view(per_page: usize, per_visit: usize, style: BoardStyle) -> BoardView {
        BoardView { per_page, page_seconds: 3.0, per_visit, style, order: Order::Rank, top: 0 }
    }

    #[test]
    fn leaderboard_pages_title_then_ranked_entries() {
        let (store, dir) = board_store(&[("A", 1.0), ("B", 3.0), ("C", 2.0)]);
        let mut lb = Leaderboard::new(store.clone(), "b", view(2, 0, BoardStyle::Pages), &TextConfig::default());
        let pages = lb.pages();
        assert_eq!(pages, [vec!["SCORES".to_string()], vec!["1 B  3 PTS".into(), "2 C  2 PTS".into()], vec!["3 A  1 PTS".into()]]);
        assert!(!lb.finished(Duration::from_secs(8)));
        assert!(lb.finished(Duration::from_secs(9)));
        assert!(!lb.drawing(Duration::from_secs(4)).paths.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn visits_rotate_through_a_big_board_and_wrap() {
        let teams: Vec<(String, f64)> = (0..12).map(|i| (format!("T{i:02}"), 100.0 - i as f64)).collect();
        let named: Vec<(&str, f64)> = teams.iter().map(|(n, s)| (n.as_str(), *s)).collect();
        let (store, dir) = board_store(&named);
        let cfg = TextConfig::default();
        let mut titles = Vec::new();
        for _ in 0..4 {
            let mut lb = Leaderboard::new(store.clone(), "b", view(1, 5, BoardStyle::Pages), &cfg);
            lb.on_air();
            let (title, lines) = lb.lines();
            titles.push(title);
            assert!(lines.len() <= 5);
        }
        assert_eq!(titles, ["SCORES 1-5", "SCORES 6-10", "SCORES 11-12", "SCORES 1-5"]);
        // A preview shows what's next without using up a visit.
        let preview = Leaderboard::new(store.clone(), "b", view(1, 5, BoardStyle::Pages), &cfg);
        assert_eq!(preview.lines().0, "SCORES 6-10");
        assert_eq!(Leaderboard::new(store.clone(), "b", view(1, 5, BoardStyle::Pages), &cfg).lines().0, "SCORES 6-10");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn long_names_scroll_as_a_ticker_that_finishes() {
        let (store, dir) = board_store(&[("TEAM TRASH(L)PANDA", 12.0), ("K0ABC", 9.0)]);
        let cfg = TextConfig::default();
        assert!(!readable_static("1 TEAM TRASH(L)PANDA  12 PTS", &cfg));
        assert!(readable_static("2 K0ABC  9 PTS", &cfg));
        let mut lb = Leaderboard::new(store.clone(), "b", view(1, 0, BoardStyle::Auto), &cfg);
        lb.on_air();
        let title = lb.drawing(Duration::from_secs(1));
        assert!(!title.paths.is_empty(), "title page first");
        let mid = lb.drawing(Duration::from_secs(10));
        assert!(!mid.paths.is_empty(), "ticker on screen");
        assert!(mid.paths.iter().flat_map(|p| &p.points).all(|p| p.x.abs() <= cfg.window + 1e-4), "clipped to the window");
        assert!(!lb.finished(Duration::from_secs(10)));
        assert!(lb.finished(Duration::from_secs(600)));
        // Short names alone stay as pages.
        store.update(|s| { s.boards[0].entries.remove(0); Ok(()) }).unwrap();
        let mut short = Leaderboard::new(store.clone(), "b", view(1, 0, BoardStyle::Auto), &cfg);
        short.drawing(Duration::ZERO);
        assert!(short.finished(Duration::from_secs(6)), "two 3 s pages");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Sign-up rush: 40 teams, all tied on 0. Every team must come round exactly once in
    /// 8 visits of 5, in sign-up order, each shown as first place.
    #[test]
    fn forty_teams_tied_for_first_each_come_round_once() {
        let teams: Vec<(String, f64)> = (1..=40).map(|i| (format!("TEAM {i:02}"), 0.0)).collect();
        let named: Vec<(&str, f64)> = teams.iter().map(|(n, s)| (n.as_str(), *s)).collect();
        let (store, dir) = board_store(&named);
        let cfg = TextConfig::default();
        let mut seen = Vec::new();
        for visit in 0..8 {
            let mut lb = Leaderboard::new(store.clone(), "b", view(1, 5, BoardStyle::Auto), &cfg);
            lb.on_air();
            let (title, lines) = lb.lines();
            assert_eq!(title, format!("SCORES {}-{}", visit * 5 + 1, visit * 5 + 5));
            assert!(lines.iter().all(|l| l.starts_with("1 TEAM ")), "{lines:?}");
            seen.extend(lines);
        }
        let expected: Vec<String> = (1..=40).map(|i| format!("1 TEAM {i:02}  0 PTS")).collect();
        assert_eq!(seen, expected);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Four-digit scores, two-digit ranks and long names: still smooth, and a visit of 5
    /// stays well under two minutes at the default ticker speed.
    #[test]
    fn worst_case_lines_stay_smooth_and_visits_stay_short() {
        use crate::optimizer::{optimize, OptimizerConfig};
        let teams: Vec<(String, f64)> = (1..=40).map(|i| (format!("TEAM TRASH(L)PANDA {i:02}"), 9999.0 - i as f64)).collect();
        let named: Vec<(&str, f64)> = teams.iter().map(|(n, s)| (n.as_str(), *s)).collect();
        let (store, dir) = board_store(&named);
        store.update(|s| { s.boards[0].unit = " POINTS".into(); Ok(()) }).unwrap();
        let cfg = TextConfig::default();
        let mut lb = Leaderboard::new(store.clone(), "b", view(1, 5, BoardStyle::Auto), &cfg);
        for _ in 0..7 {
            lb.on_air(); // advance to places 36-40
        }
        lb.on_air();
        let (title, lines) = lb.lines();
        assert_eq!(title, "SCORES 36-40");
        assert_eq!(lines[4], "40 TEAM TRASH(L)PANDA 40  9959 POINTS");
        let visit = lb.duration().unwrap().as_secs_f32();
        assert!(visit < 120.0, "a visit of 5 takes {visit:.0} s");
        let quick = TextConfig { ticker_speed: cfg.ticker_speed * 1.5, ..cfg.clone() };
        let mut faster = Leaderboard::new(store.clone(), "b", view(1, 5, BoardStyle::Auto), &quick);
        faster.on_air();
        assert!(faster.duration().unwrap().as_secs_f32() < visit * 0.75, "ticker_speed shortens visits");
        let mut worst = 0;
        for k in 0..200 {
            let frame = optimize(&lb.drawing(Duration::from_secs_f32(3.0 + k as f32 * 0.3)), &OptimizerConfig::default());
            worst = worst.max(frame.len());
        }
        assert!(worst < 600, "ticker frames up to {worst} points ({:.0} Hz)", 20_000.0 / worst as f32);
        eprintln!("worst case: visit {visit:.0} s, ticker up to {worst} points ({:.0} Hz)", 20_000.0 / worst as f32);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn ticker_keeps_the_place_number_still_while_the_name_scrolls() {
        let (store, dir) = board_store(&[("TEAM TRASH(L)PANDA", 12.0), ("K0ABC", 9.0)]);
        let cfg = TextConfig::default();
        let mut lb = Leaderboard::new(store.clone(), "b", view(1, 0, BoardStyle::Ticker), &cfg);
        lb.on_air();
        lb.drawing(Duration::ZERO);
        let Some(Some(ticker)) = &lb.ticker else { panic!("expected a ticker") };
        let (rank, first, second_rank) = (ticker.entries[0].rank.clone(), ticker.entries[0].seconds, ticker.entries[1].rank.clone());
        let rank_right = rank.iter().flat_map(|p| &p.points).map(|p| p.x).fold(f32::MIN, f32::max);
        assert!(rank.iter().flat_map(|p| &p.points).all(|p| p.x >= -cfg.window - 1e-4), "number inside the field");
        let (a, b) = (lb.drawing(Duration::from_secs(5)), lb.drawing(Duration::from_secs(6)));
        for frame in [&a, &b] {
            assert!(rank.iter().all(|r| frame.paths.contains(r)), "number drawn, unmoved");
            let scrolling = frame.paths.iter().filter(|p| !rank.contains(p));
            assert!(scrolling.flat_map(|p| &p.points).all(|p| p.x > rank_right), "name stays right of the number");
        }
        assert_ne!(a, b, "the name moves");
        // The second place's number replaces the first once its name comes in.
        let later = lb.drawing(Duration::from_secs_f32(3.0 + first + 1.0));
        assert!(second_rank.iter().all(|r| later.paths.contains(r)));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A visit of five: first place on the top row, fifth on the bottom row.
    #[test]
    fn places_step_down_the_field_one_row_each() {
        let teams: Vec<(String, f64)> = (1..=5).map(|i| (format!("TEAM TRASH(L)PANDA {i}"), 100.0 - i as f64)).collect();
        let named: Vec<(&str, f64)> = teams.iter().map(|(n, s)| (n.as_str(), *s)).collect();
        let (store, dir) = board_store(&named);
        let cfg = TextConfig::default();
        let mid_y = |d: &Drawing| {
            let ys: Vec<f32> = d.paths.iter().flat_map(|p| &p.points).map(|p| p.y).collect();
            (ys.iter().cloned().fold(f32::MIN, f32::max) + ys.iter().cloned().fold(f32::MAX, f32::min)) / 2.0
        };
        for style in [BoardStyle::Ticker, BoardStyle::Pages] {
            let mut lb = Leaderboard::new(store.clone(), "b", view(1, 5, style), &cfg);
            lb.on_air();
            let title = lb.drawing(Duration::from_secs(1));
            assert!(title.paths.iter().flat_map(|p| &p.points).any(|p| p.y > 0.8), "{style:?}: title at the top");
            let mut rows = Vec::new();
            let mut t = 3.0;
            while t < lb.duration().unwrap().as_secs_f32() {
                let d = lb.drawing(Duration::from_secs_f32(t));
                if !d.paths.is_empty() {
                    let y = mid_y(&d);
                    if rows.last().is_none_or(|&r: &f32| (r - y).abs() > 0.1) {
                        rows.push(y);
                    }
                }
                t += 0.5;
            }
            assert_eq!(rows.len(), 5, "{style:?}: five rows, got {rows:?}");
            assert!(rows.windows(2).all(|w| w[1] < w[0]), "{style:?}: each lower than the last: {rows:?}");
            assert!(rows[0] > 0.6 && rows[4] < -0.6, "{style:?}: top to bottom: {rows:?}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn leaders_show_the_top_places_every_visit() {
        let (store, dir) = board_store(&[("A", 1.0), ("B", 5.0), ("C", 3.0), ("D", 4.0), ("E", 2.0)]);
        let leaders = BoardView { top: 3, ..view(1, 0, BoardStyle::Pages) };
        for _ in 0..3 {
            let mut lb = Leaderboard::new(store.clone(), "b", leaders, &TextConfig::default());
            lb.on_air();
            assert_eq!(lb.lines(), ("SCORES LEADERS".to_string(), vec!["1 B  5 PTS".into(), "2 D  4 PTS".into(), "3 C  3 PTS".into()]));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Everyone by name, with their place, five a visit; the name order rotates on its own.
    #[test]
    fn participants_by_name_come_round_in_visits_with_their_places() {
        let teams: Vec<(String, f64)> = (0..12).map(|i| (format!("{}TEAM", (b'L' - i as u8) as char), i as f64)).collect();
        let named: Vec<(&str, f64)> = teams.iter().map(|(n, s)| (n.as_str(), *s)).collect();
        let (store, dir) = board_store(&named);
        let alpha = BoardView { order: Order::Alpha, ..view(1, 0, BoardStyle::Pages) };
        let mut seen = Vec::new();
        for title in ["SCORES A-E", "SCORES F-J", "SCORES K-L"] {
            let mut lb = Leaderboard::new(store.clone(), "b", alpha, &TextConfig::default());
            lb.on_air();
            let (t, lines) = lb.lines();
            assert_eq!(t, title);
            seen.extend(lines);
        }
        assert_eq!(seen[0], "1 ATEAM  11 PTS", "best team, listed first by name");
        assert_eq!(seen[11], "12 LTEAM  0 PTS");
        // The ranked order of the same board keeps its own rotation.
        let mut ranked = Leaderboard::new(store.clone(), "b", view(1, 0, BoardStyle::Pages), &TextConfig::default());
        ranked.on_air();
        assert_eq!(ranked.lines().0, "SCORES 1-5");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// "1" and "12" start at the same x, at the left edge of the field.
    #[test]
    fn ticker_numbers_are_flush_left() {
        let teams: Vec<(String, f64)> = (1..=12).map(|i| (format!("TEAM TRASH(L)PANDA {i}"), 100.0 - i as f64)).collect();
        let named: Vec<(&str, f64)> = teams.iter().map(|(n, s)| (n.as_str(), *s)).collect();
        let (store, dir) = board_store(&named);
        let cfg = TextConfig::default();
        let mut lb = Leaderboard::new(store.clone(), "b", view(1, 12, BoardStyle::Ticker), &cfg);
        lb.on_air();
        lb.drawing(Duration::ZERO);
        let Some(Some(ticker)) = &lb.ticker else { panic!("expected a ticker") };
        let left = |k: usize| ticker.entries[k].rank.iter().flat_map(|p| &p.points).map(|p| p.x).fold(f32::MAX, f32::min);
        assert!((left(0) - left(11)).abs() < 1e-4, "1 at {}, 12 at {}", left(0), left(11));
        assert!((left(0) + cfg.window).abs() < 1e-4);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn ticker_is_fixed_for_the_visit() {
        let (store, dir) = board_store(&[("TEAM TRASH(L)PANDA", 12.0), ("K0ABC", 9.0)]);
        let cfg = TextConfig::default();
        let mut lb = Leaderboard::new(store.clone(), "b", view(1, 0, BoardStyle::Ticker), &cfg);
        lb.on_air();
        let before = lb.drawing(Duration::from_secs(8));
        store.update(|s| { s.boards[0].entries[1].score = 50.0; Ok(()) }).unwrap();
        assert_eq!(lb.drawing(Duration::from_secs(8)), before, "no jump mid-scroll");
        lb.on_air();
        lb.drawing(Duration::from_secs(1));
        assert_ne!(lb.drawing(Duration::from_secs(8)), before, "next visit has the new order");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
