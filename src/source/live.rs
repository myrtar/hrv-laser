//! Sources that draw live show data: event countdowns and leaderboards. They read the
//! show store on every frame, so edits (new times, new scores) appear immediately.

use std::sync::Arc;
use std::time::Duration;

use super::text::{block, TextConfig};
use super::Source;
use crate::geom::Drawing;
use crate::show::{Phase, ShowStore};

/// Re-lays-out text only when the lines change.
#[derive(Default)]
struct BlockCache {
    lines: Vec<String>,
    drawing: Drawing,
}

impl BlockCache {
    fn get(&mut self, lines: Vec<String>, cfg: &TextConfig) -> Drawing {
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

/// A title page, then the ranked entries a few lines per page.
pub struct Leaderboard {
    store: Arc<ShowStore>,
    board: String,
    per_page: usize,
    page_seconds: f32,
    cfg: TextConfig,
    cache: BlockCache,
}

impl Leaderboard {
    pub fn new(store: Arc<ShowStore>, board: &str, per_page: usize, page_seconds: f32, cfg: &TextConfig) -> Self {
        Self {
            store,
            board: board.into(),
            per_page: per_page.max(1),
            page_seconds: page_seconds.max(0.5),
            cfg: cfg.clone(),
            cache: BlockCache::default(),
        }
    }

    pub fn pages(&self) -> Vec<Vec<String>> {
        let show = self.store.read();
        let Some(b) = show.board(&self.board) else {
            return vec![vec![format!("NO BOARD {}", self.board.to_uppercase())]];
        };
        let mut pages = vec![vec![b.title.clone()]];
        let ranked = b.ranked();
        if ranked.is_empty() {
            pages.push(vec!["NO SCORES YET".into()]);
        }
        for chunk in ranked.chunks(self.per_page) {
            pages.push(chunk.iter().map(|(rank, e)| format!("{rank}. {}  {}{}", e.name, score(e.score), b.unit)).collect());
        }
        pages
    }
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

    fn drawing(&mut self, t: Duration) -> Drawing {
        let mut pages = self.pages();
        let page = (t.as_secs_f32() / self.page_seconds) as usize % pages.len();
        let lines = pages.swap_remove(page);
        self.cache.get(lines, &self.cfg)
    }

    fn finished(&self, t: Duration) -> bool {
        t.as_secs_f32() >= self.page_seconds * self.pages().len() as f32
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
        assert_eq!(score(3.14159), "3.14");
    }

    #[test]
    fn countdown_follows_event_phase() {
        let (store, dir) = store();
        let now = chrono::Local::now().naive_local();
        let set = |start: i64, end: i64| {
            store
                .update(|s| {
                    s.events = vec![Event {
                        id: "e".into(),
                        name: "FOX HUNT".into(),
                        start: now + chrono::Duration::seconds(start),
                        end: now + chrono::Duration::seconds(end),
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

    #[test]
    fn leaderboard_pages_title_then_ranked_entries() {
        let (store, dir) = store();
        store
            .update(|s| {
                s.boards = vec![Board {
                    id: "b".into(),
                    title: "SCORES".into(),
                    ascending: false,
                    unit: " PTS".into(),
                    entries: ["A", "B", "C"].iter().zip([1.0, 3.0, 2.0]).map(|(n, s)| Entry { name: (*n).into(), score: s }).collect(),
                }];
                Ok(())
            })
            .unwrap();
        let mut lb = Leaderboard::new(store.clone(), "b", 2, 3.0, &TextConfig::default());
        let pages = lb.pages();
        assert_eq!(pages, [vec!["SCORES".to_string()], vec!["1. B  3 PTS".into(), "2. C  2 PTS".into()], vec!["3. A  1 PTS".into()]]);
        assert!(!lb.finished(Duration::from_secs(8)));
        assert!(lb.finished(Duration::from_secs(9)));
        assert!(!lb.drawing(Duration::from_secs(4)).paths.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
