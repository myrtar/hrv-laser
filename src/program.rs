//! Decides what is on: the playlist cycling through the show's items, a manual "take"
//! (something the DJ fired that holds until released), or nothing (blackout).

use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::calibration::Calibration;
use crate::config::Config;
use crate::show::{Item, ShowStore};
use crate::source::{Content, Source};

/// For items with `seconds = 0` whose content never finishes on its own.
const DEFAULT_SECONDS: f32 = 10.0;
/// Safety cap for content that should finish (marquee, board) but takes too long.
const MAX_AUTO_SECONDS: f32 = 180.0;
/// After finding nothing playable, wait this long before scanning the playlist again.
const IDLE_RETRY: Duration = Duration::from_secs(2);

/// What's playing, for the web UI and `status`.
#[derive(Clone, Debug, Default, Serialize)]
pub struct NowPlaying {
    pub blackout: bool,
    pub hold: bool,
    /// Label of the manual take, if one is active.
    pub take: Option<String>,
    /// Playlist item id (also set while a take or blackout is covering it).
    pub item: Option<String>,
    pub label: String,
    pub elapsed: f32,
    pub remaining: Option<f32>,
    /// Label of the playlist item that comes next.
    pub next: Option<String>,
    pub pps: u32,
    pub frame_points: usize,
    /// Live calibration (adjustable from the UI; copy into the config to keep it).
    pub calibration: Calibration,
}

struct Playing {
    item: Option<Item>,
    label: String,
    source: Box<dyn Source>,
    started: Instant,
}

impl Playing {
    fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    /// When a playlist item has had its time.
    fn done(&self) -> bool {
        let Some(item) = &self.item else { return false };
        let t = self.elapsed();
        let secs = t.as_secs_f32();
        if item.seconds > 0.0 {
            return secs >= item.seconds;
        }
        match item.content {
            Content::Marquee { .. } | Content::Leaderboard { .. } => self.source.finished(t) || secs >= MAX_AUTO_SECONDS,
            _ => secs >= DEFAULT_SECONDS,
        }
    }

    fn remaining(&self) -> Option<f32> {
        let item = self.item.as_ref()?;
        (item.seconds > 0.0).then(|| (item.seconds - self.elapsed().as_secs_f32()).max(0.0))
    }
}

pub struct Program {
    store: Arc<ShowStore>,
    cfg: Config,
    hold: bool,
    blackout: bool,
    take: Option<Playing>,
    current: Option<Playing>,
    /// Position in the playlist of the current (or last played) item.
    index: Option<usize>,
    revision: u64,
    idle_until: Option<Instant>,
}

impl Program {
    pub fn new(store: Arc<ShowStore>, cfg: Config) -> Self {
        Self {
            revision: store.revision(),
            store,
            cfg,
            hold: false,
            blackout: false,
            take: None,
            current: None,
            index: None,
            idle_until: None,
        }
    }

    /// Advances the playlist and follows show edits. True if the active source changed.
    pub fn update(&mut self) -> bool {
        let mut changed = false;
        let rev = self.store.revision();
        if rev != self.revision {
            self.revision = rev;
            changed |= self.follow_edits();
        }
        let playlist_on_air = !self.blackout && self.take.is_none();
        let due = match &self.current {
            None => self.idle_until.is_none_or(|t| Instant::now() >= t),
            Some(p) => playlist_on_air && !self.hold && p.done(),
        };
        if due {
            changed |= self.step(1);
        }
        changed
    }

    /// The source to draw and how long it has been on, or None for blackout/nothing.
    pub fn active(&mut self) -> Option<(&mut dyn Source, Duration)> {
        if self.blackout {
            return None;
        }
        let p = self.take.as_mut().or(self.current.as_mut())?;
        let t = p.elapsed();
        Some((p.source.as_mut(), t))
    }

    pub fn next(&mut self) -> bool {
        self.take = None;
        self.step(1)
    }

    pub fn prev(&mut self) -> bool {
        self.take = None;
        self.step(-1)
    }

    /// Jumps to an item (even a disabled one); the cycle continues from there.
    pub fn play(&mut self, id: &str) -> Result<(), String> {
        let (pos, item) = {
            let show = self.store.read();
            let pos = show.items.iter().position(|i| i.id == id).ok_or_else(|| format!("no item {id:?}"))?;
            (pos, show.items[pos].clone())
        };
        let playing = self.start(item).map_err(|e| format!("{e:#}"))?;
        self.take = None;
        self.current = Some(playing);
        self.index = Some(pos);
        Ok(())
    }

    pub fn take(&mut self, content: Content) -> Result<(), String> {
        let label = content.label(&self.store.read());
        let source = content.build(&self.cfg, &self.store).map_err(|e| format!("{e:#}"))?;
        self.take = Some(Playing { item: None, label, source, started: Instant::now() });
        Ok(())
    }

    /// Ends a take; the playlist moves on to its next item.
    pub fn release(&mut self) -> bool {
        if self.take.take().is_none() {
            return false;
        }
        self.step(1);
        true
    }

    pub fn set_hold(&mut self, hold: bool) {
        self.hold = hold;
        if !hold {
            self.restart_current();
        }
    }

    pub fn set_blackout(&mut self, blackout: bool) {
        if self.blackout && !blackout {
            self.restart_current();
        }
        self.blackout = blackout;
    }

    pub fn now_playing(&self) -> NowPlaying {
        let on = if self.blackout { None } else { self.take.as_ref().or(self.current.as_ref()) };
        NowPlaying {
            blackout: self.blackout,
            hold: self.hold,
            take: self.take.as_ref().map(|t| t.label.clone()),
            item: self.current.as_ref().and_then(|p| p.item.as_ref().map(|i| i.id.clone())),
            label: on.map_or_else(|| if self.blackout { "BLACKOUT".into() } else { "nothing playable".into() }, |p| p.label.clone()),
            elapsed: on.map_or(0.0, |p| p.elapsed().as_secs_f32()),
            remaining: if self.take.is_some() || self.blackout { None } else { self.current.as_ref().and_then(Playing::remaining) },
            next: self.peek(1).map(|(_, item)| item.content.label(&self.store.read())),
            ..Default::default()
        }
    }

    fn restart_current(&mut self) {
        if let Some(p) = &mut self.current {
            p.started = Instant::now();
        }
    }

    fn start(&self, item: Item) -> anyhow::Result<Playing> {
        let label = item.content.label(&self.store.read());
        let source = item.content.build(&self.cfg, &self.store)?;
        Ok(Playing { item: Some(item), label, source, started: Instant::now() })
    }

    /// The next playable item `dir` steps from the current position, cycling.
    fn peek(&self, dir: isize) -> Option<(usize, Item)> {
        let show = self.store.read();
        let n = show.items.len() as isize;
        if n == 0 {
            return None;
        }
        let from = self.index.map_or(if dir > 0 { -1 } else { 0 }, |i| i as isize);
        (1..=n).map(|k| (from + dir * k).rem_euclid(n) as usize).find_map(|i| {
            let item = &show.items[i];
            (item.enabled && item.content.playable(&show)).then(|| (i, item.clone()))
        })
    }

    /// Moves to the next playable item that builds, skipping (and reporting) broken ones.
    fn step(&mut self, dir: isize) -> bool {
        let tries = self.store.read().items.len();
        for _ in 0..tries {
            let Some((pos, item)) = self.peek(dir) else { break };
            self.index = Some(pos);
            match self.start(item) {
                Ok(p) => {
                    self.current = Some(p);
                    self.idle_until = None;
                    return true;
                }
                Err(e) => eprintln!("skipping item {:?}: {e:#}", self.store.read().items[pos].id),
            }
        }
        let had = self.current.take().is_some();
        self.idle_until = Some(Instant::now() + IDLE_RETRY);
        had
    }

    /// Rebuilds or replaces the current item if the show changed under it.
    fn follow_edits(&mut self) -> bool {
        let Some(cur) = self.current.as_ref().and_then(|p| p.item.clone()) else {
            self.idle_until = None;
            return false;
        };
        let found = {
            let show = self.store.read();
            show.items.iter().position(|i| i.id == cur.id).map(|pos| (pos, show.items[pos].clone()))
        };
        match found {
            Some((pos, item)) if item.enabled => {
                self.index = Some(pos);
                if item == cur {
                    return false;
                }
                match self.start(item) {
                    Ok(mut p) => {
                        p.started = self.current.as_ref().map_or(p.started, |c| c.started);
                        self.current = Some(p);
                        true
                    }
                    Err(_) => self.step(1),
                }
            }
            Some((pos, _)) => {
                self.index = Some(pos);
                self.step(1)
            }
            None => self.step(1),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::show::Show;

    fn program(items: Vec<Item>) -> (Program, Arc<ShowStore>, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("hrv-program-test-{}-{:?}", std::process::id(), std::thread::current().id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = ShowStore::open(&dir).unwrap();
        store.update(|s| { *s = Show { items, ..Default::default() }; Ok(()) }).unwrap();
        (Program::new(store.clone(), Config::default()), store, dir)
    }

    fn text(id: &str, seconds: f32) -> Item {
        Item { id: id.into(), enabled: true, seconds, content: Content::Text { text: id.to_uppercase() } }
    }

    fn on(p: &Program) -> Option<String> {
        p.now_playing().item
    }

    #[test]
    fn cycles_skips_disabled_and_unplayable_and_wraps() {
        let mut off = text("b", 1.0);
        off.enabled = false;
        let orphan = Item { id: "c".into(), enabled: true, seconds: 1.0, content: Content::Countdown { event: "gone".into(), after_text: "X".into() } };
        let (mut p, _store, dir) = program(vec![text("a", 1.0), off, orphan, text("d", 1.0)]);
        assert!(p.update());
        assert_eq!(on(&p).as_deref(), Some("a"));
        assert_eq!(p.now_playing().next.as_deref(), Some("D"));
        p.next();
        assert_eq!(on(&p).as_deref(), Some("d"));
        p.next();
        assert_eq!(on(&p).as_deref(), Some("a"));
        p.prev();
        assert_eq!(on(&p).as_deref(), Some("d"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn advances_when_time_is_up_unless_held() {
        let (mut p, _store, dir) = program(vec![text("a", 0.05), text("b", 5.0)]);
        p.update();
        p.set_hold(true);
        std::thread::sleep(Duration::from_millis(80));
        assert!(!p.update());
        assert_eq!(on(&p).as_deref(), Some("a"));
        p.set_hold(false); // restarts the item's clock
        std::thread::sleep(Duration::from_millis(80));
        assert!(p.update());
        assert_eq!(on(&p).as_deref(), Some("b"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn take_covers_playlist_until_released_and_blackout_hides_everything() {
        let (mut p, _store, dir) = program(vec![text("a", 0.01), text("b", 5.0)]);
        p.update();
        p.take(Content::Pattern { name: "ilda".into() }).unwrap();
        std::thread::sleep(Duration::from_millis(30));
        assert!(!p.update(), "playlist paused under a take");
        assert_eq!(p.active().unwrap().0.name(), "pattern:ilda");
        assert!(p.release());
        assert_eq!(on(&p).as_deref(), Some("b"));
        p.set_blackout(true);
        assert!(p.active().is_none());
        assert_eq!(p.now_playing().label, "BLACKOUT");
        p.set_blackout(false);
        assert!(p.active().is_some());
        assert!(p.take(Content::Pattern { name: "nope".into() }).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn follows_edits_to_the_playing_item() {
        let (mut p, store, dir) = program(vec![text("a", 5.0), text("b", 5.0)]);
        p.update();
        store.update(|s| { s.items[0].content = Content::Text { text: "CHANGED".into() }; Ok(()) }).unwrap();
        assert!(p.update());
        assert_eq!(p.now_playing().label, "CHANGED");
        store.update(|s| { s.items.remove(0); Ok(()) }).unwrap();
        assert!(p.update());
        assert_eq!(on(&p).as_deref(), Some("b"));
        store.update(|s| { s.items.clear(); Ok(()) }).unwrap();
        p.update();
        assert!(p.active().is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
