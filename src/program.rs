//! Decides what is on: the playlist cycling through the show's items, a manual "take"
//! (something the DJ fired that holds until released), or nothing (blackout).
//!
//! A `group` item in the playlist is a slot for a sub-playlist: each time the cycle
//! reaches it, it plays the group's next item (or next few), then the cycle carries on.
//! Locked to a group, the show plays only its items, each for its own time, until let go.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::calibration::Calibration;
use crate::config::Config;
use crate::show::{Item, ShowStore};
use crate::health::{assess, Health};
use crate::source::proprio::{alert_label, Mode, SelfCheck};
use crate::sdr::{RadioState, Status};
use crate::source::{Content, FxSource, Source};

/// For items with `seconds = 0` whose content never finishes on its own.
pub const DEFAULT_SECONDS: f32 = 5.0;
/// Safety cap for content that should finish (marquee, board) but takes too long.
const MAX_AUTO_SECONDS: f32 = 180.0;
/// After finding nothing playable, wait this long before scanning the playlist again.
const IDLE_RETRY: Duration = Duration::from_secs(2);
/// How often the self-check's thresholds are looked at.
const ALERT_CHECK: Duration = Duration::from_secs(1);
/// How often the radio channels are looked at for a break-in, and a break-in for its end.
const RADIO_CHECK: Duration = Duration::from_millis(250);

/// A radio channel cutting in (in the alert's place, below it in rank): when it ends.
struct BreakIn {
    hz: u64,
    hang: Duration,
    max: Duration,
    at: Instant,
}

/// What's playing, for the web UI and `status`.
#[derive(Clone, Debug, Default, Serialize)]
pub struct NowPlaying {
    pub blackout: bool,
    pub hold: bool,
    /// Locked to a group (its id): only its items play, one after another.
    pub locked: Option<String>,
    /// Label of the manual take, if one is active.
    pub take: Option<String>,
    /// Playlist item id (also set while a take or blackout is covering it). For a group
    /// slot, the slot's id; `group` then names the group being played from. None while
    /// locked to a group from outside the playlist.
    pub item: Option<String>,
    pub group: Option<String>,
    /// While playing from a group: the member's id within it.
    pub member: Option<String>,
    pub label: String,
    pub elapsed: f32,
    pub remaining: Option<f32>,
    /// Label of the playlist item that comes next.
    pub next: Option<String>,
    pub pps: u32,
    pub frame_points: usize,
    /// Live calibration (adjustable from the UI; saving it keeps it with the show).
    pub calibration: Calibration,
    /// Where a restart would take calibration from ("show" or "config"), and whether the
    /// live calibration matches it (false = unsaved changes).
    pub calibration_source: &'static str,
    pub calibration_saved: bool,
    /// Seconds of rest left, while resting between items.
    pub resting: Option<f32>,
    pub rest_percent: f32,
    /// Laser timing in effect, µs.
    pub laser_shift_us: Option<i64>,
    /// What it moves in, µs: one point when the stream does the timing (Helios); None
    /// when a laser pin times it to the microsecond.
    pub laser_shift_step_us: Option<f64>,
    /// Points a sharp corner is held: the calibration's, or the config's when not measured.
    pub corner_points: usize,
    /// The output in use ("audio", "helios", ...): the calibration belongs to it.
    pub output: &'static str,
    /// The output device can't be reached: the show runs on, but nothing reaches the mirrors.
    pub output_down: bool,
    /// Times the output device has dropped out and come back since the start.
    pub output_reconnects: u64,
    /// The show is frozen: the output isn't reaching the mirrors, or setup mode has the laser.
    pub frozen: bool,
    /// Setup mode has the laser (a keyboard is plugged into the host): what it's doing.
    pub setup: Option<String>,
    /// Beacons due on the spare colour channels, and whether each is going out.
    pub beacons: Vec<crate::beacon::Status>,
}

struct Playing {
    /// The main-playlist item this came from (for a group member, the group's slot; None
    /// when the show was locked to the group directly).
    slot: Option<String>,
    /// What is actually on: a main item or a group member. None for a take.
    item: Option<Item>,
    visit: Option<Visit>,
    label: String,
    source: Box<dyn Source>,
    started: Instant,
    /// A take's own size (items carry theirs in `item`).
    take_scale: f32,
    /// A take's smoothing (items carry theirs in `item`).
    take_smoothing: f32,
}

impl Playing {
    /// Time on air by the program's clock (`Program::now`), which stops while frozen.
    fn elapsed(&self, now: Instant) -> Duration {
        now.saturating_duration_since(self.started)
    }

    /// When a playlist item has had its time.
    fn done(&self, now: Instant) -> bool {
        let Some(item) = &self.item else { return false };
        let t = self.elapsed(now);
        let secs = t.as_secs_f32();
        if item.seconds > 0.0 {
            return secs >= item.seconds;
        }
        // Content that ends on its own (marquee pass, board visit, trace) runs until then.
        match self.source.duration() {
            Some(_) => self.source.finished(t) || secs >= MAX_AUTO_SECONDS,
            None => secs >= DEFAULT_SECONDS,
        }
    }

    /// Fixed time left, or for content that ends on its own, how long it has to go.
    fn remaining(&self, now: Instant) -> Option<f32> {
        let item = self.item.as_ref()?;
        let total = if item.seconds > 0.0 { item.seconds } else { self.source.duration()?.as_secs_f32().min(MAX_AUTO_SECONDS) };
        Some((total - self.elapsed(now).as_secs_f32()).max(0.0))
    }
}

/// Playing from a group: which one, and how many more of its items this visit.
#[derive(Clone)]
struct Visit {
    group: String,
    name: String,
    left: usize,
    /// The slot item's size, applied on top of each member's.
    scale: f32,
}

/// The show locked to one group.
struct Lock {
    group: String,
    /// The playlist slot it was locked from, if it was: its size applies.
    slot: Option<String>,
}

/// A cool-down between items: output parked and dark until `until`.
struct Rest {
    until: Instant,
    /// Hold repeats the same item after resting instead of moving on.
    repeat: bool,
}

/// Rests shorter than this aren't worth parking the mirrors for.
const MIN_REST: Duration = Duration::from_millis(100);

pub struct Program {
    store: Arc<ShowStore>,
    cfg: Config,
    hold: bool,
    /// Only this group's items play. A hold on top stays on the one that's on.
    lock: Option<Lock>,
    blackout: bool,
    take: Option<Playing>,
    current: Option<Playing>,
    /// Position in the playlist of the current (or last played) item.
    index: Option<usize>,
    revision: u64,
    idle_until: Option<Instant>,
    rest: Option<Rest>,
    /// Per group: the next position (in order) or the last one played (shuffle).
    rotation: HashMap<String, usize>,
    rng: u64,
    /// When the show was frozen (the output stopped reaching the mirrors, or setup mode
    /// took the laser); None = running.
    frozen_at: Option<Instant>,
    /// Show size and rest, from the live calibration (the engine keeps them in step).
    size: f32,
    rest_percent: f32,
    /// When the program started: the self-check slide is in the cycle for a while after.
    started: Instant,
    /// A self-check alert cutting in over the playlist; the item under it waits, its clock
    /// held, and carries on when the alert has had its pass.
    alert: Option<Playing>,
    /// Checks already alerted on, and when: they cut in again only after the renotify time,
    /// or once they've cleared and fire anew.
    alerted: HashMap<&'static str, Instant>,
    last_check: Option<Instant>,
    health: Option<Arc<Health>>,
    /// Set while the alert slot holds a radio break-in rather than a self-check alert.
    break_in: Option<BreakIn>,
    /// Per channel, the opening it last broke in for (its `open_since`): once per transmission.
    broke_in: HashMap<u64, Instant>,
    last_radio: Option<Instant>,
    /// The receiver; None = the process's own (`sdr::get`), looked up as needed.
    radio: Option<Arc<RadioState>>,
}

fn xorshift(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state
}

impl Program {
    pub fn new(store: Arc<ShowStore>, cfg: Config) -> Self {
        Self {
            revision: store.revision(),
            store,
            cfg,
            hold: false,
            lock: None,
            blackout: false,
            take: None,
            current: None,
            index: None,
            idle_until: None,
            rest: None,
            rotation: HashMap::new(),
            rng: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64) | 1,
            frozen_at: None,
            size: 1.0,
            rest_percent: 0.0,
            started: Instant::now(),
            alert: None,
            alerted: HashMap::new(),
            last_check: None,
            health: crate::health::get(),
            break_in: None,
            broke_in: HashMap::new(),
            last_radio: None,
            radio: None,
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
        if self.frozen_at.is_some() {
            return changed;
        }
        let now = self.now();
        if self.alert.is_none() {
            // A DJ action or blackout took it off.
            self.break_in = None;
        }
        let check_due = self.last_check.is_none_or(|t| now.saturating_duration_since(t) >= ALERT_CHECK);
        let radio_due = self.last_radio.is_none_or(|t| now.saturating_duration_since(t) >= RADIO_CHECK);
        if self.break_in.is_some() {
            // A self-check alert outranks a break-in.
            if check_due {
                self.last_check = Some(now);
                if self.check_alerts() {
                    return true;
                }
            }
            if radio_due {
                self.last_radio = Some(now);
                if self.break_in_over() {
                    self.end_alert();
                    return true;
                }
            }
            return changed;
        }
        if let Some(a) = &self.alert {
            if a.done(now) {
                self.end_alert();
                return true;
            }
            return changed;
        }
        if !self.blackout && self.take.is_none() && check_due {
            self.last_check = Some(now);
            if self.check_alerts() {
                return true;
            }
        }
        if !self.blackout && self.take.is_none() && radio_due {
            self.last_radio = Some(now);
            if self.check_break_ins() {
                return true;
            }
        }
        let playlist_on_air = !self.blackout && self.take.is_none();
        if let Some(rest) = &self.rest {
            if now < rest.until {
                return changed;
            }
            let repeat = rest.repeat;
            self.rest = None;
            if repeat {
                self.restart_current();
            } else {
                self.advance();
            }
            return true;
        }
        let Some(p) = &self.current else {
            if self.idle_until.is_none_or(|t| now >= t) {
                changed |= self.step(1);
            }
            return changed;
        };
        if !(playlist_on_air && p.done(now)) {
            return changed;
        }
        // The item has had its time: rest if the hardware needs it, then move on
        // (or, when holding, show the same item again).
        let rest = crate::show::rest_after(self.rest_percent, p.elapsed(now));
        if rest >= MIN_REST {
            self.rest = Some(Rest { until: now + rest, repeat: self.hold });
            return true;
        }
        if self.hold {
            self.restart_current();
            return changed;
        }
        self.advance() || changed
    }

    /// The source to draw and how long it has been on, or None for blackout/nothing.
    /// Also the size to draw it at: show size × item size (× group slot size), and how
    /// smoothed to draw it (the item's own; a group member's, not its slot's).
    pub fn active(&mut self) -> Option<(&mut dyn Source, Duration, f32, f32)> {
        if self.blackout {
            return None;
        }
        let (show_scale, now) = (self.size, self.now());
        let p = if self.take.is_some() {
            self.take.as_mut()
        } else if self.alert.is_some() {
            self.alert.as_mut()
        } else if self.rest.is_some() {
            None
        } else {
            self.current.as_mut()
        }?;
        let item_scale = p.item.as_ref().map_or(p.take_scale, |i| i.scale) * p.visit.as_ref().map_or(1.0, |v| v.scale);
        let smoothing = p.item.as_ref().map_or(p.take_smoothing, Item::smoothing);
        let t = p.elapsed(now);
        Some((p.source.as_mut(), t, show_scale * item_scale, smoothing))
    }

    /// The program's clock: real time, except that it stands still while frozen.
    fn now(&self) -> Instant {
        self.frozen_at.unwrap_or_else(Instant::now)
    }

    pub fn frozen(&self) -> bool {
        self.frozen_at.is_some()
    }

    /// Freezes the show (the output stopped reaching the mirrors, or setup mode has the
    /// laser) or resumes it. Frozen,
    /// nothing advances: the item on air, a rest and the playlist all wait, and resume from
    /// the same point, as if the time in between hadn't happened. DJ actions still work;
    /// what they start begins when the show resumes.
    pub fn set_frozen(&mut self, frozen: bool) {
        match (frozen, self.frozen_at) {
            (true, None) => self.frozen_at = Some(Instant::now()),
            (false, Some(at)) => {
                self.frozen_at = None;
                let gap = at.elapsed();
                for p in [self.current.as_mut(), self.take.as_mut(), self.alert.as_mut()].into_iter().flatten() {
                    p.started += gap;
                }
                if let Some(r) = &mut self.rest {
                    r.until += gap;
                }
                if let Some(t) = &mut self.idle_until {
                    *t += gap;
                }
            }
            _ => {}
        }
    }

    /// Takes show size and rest from a (sanitized) calibration.
    pub fn follow(&mut self, cal: &crate::calibration::Calibration) {
        self.size = cal.size;
        self.rest_percent = cal.rest_percent;
    }

    /// Show-wide size (part of the calibration).
    pub fn set_scale(&mut self, scale: f32) -> Result<(), String> {
        if !crate::show::SHOW_SCALE.contains(&scale) {
            return Err(format!("size must be {:.0} to {:.0} %", crate::show::SHOW_SCALE.start() * 100.0, crate::show::SHOW_SCALE.end() * 100.0));
        }
        self.size = scale;
        Ok(())
    }

    // DJ actions put something on now, cutting any rest short.

    pub fn next(&mut self) -> bool {
        self.alert = None;
        self.take = None;
        self.rest = None;
        self.advance()
    }

    pub fn prev(&mut self) -> bool {
        self.alert = None;
        self.take = None;
        self.rest = None;
        if self.lock.is_some() { self.step_group(-1) } else { self.step(-1) }
    }

    /// Jumps to an item (even a disabled one); the cycle continues from there, locked to a
    /// group no more.
    pub fn play(&mut self, id: &str) -> Result<(), String> {
        let (pos, item) = {
            let show = self.store.read();
            let pos = show.items.iter().position(|i| i.id == id).ok_or_else(|| format!("no item {id:?}"))?;
            (pos, show.items[pos].clone())
        };
        let playing = self.start_slot(item).map_err(|e| format!("{e:#}"))?;
        self.alert = None;
        self.take = None;
        self.rest = None;
        self.current = Some(playing);
        self.index = Some(pos);
        self.lock = None;
        Ok(())
    }

    /// Locks the show to a group: its items play in turn, each for its own time, until
    /// `set_hold(false)` or another item is played. `slot`: the playlist item it's locked
    /// from, whose size then applies; the playlist later carries on from there.
    pub fn play_group(&mut self, group: &str, slot: Option<&str>) -> Result<(), String> {
        let pos = match slot {
            None => None,
            Some(id) => {
                let show = self.store.read();
                let pos = show.items.iter().position(|i| i.id == id).ok_or_else(|| format!("no item {id:?}"))?;
                if !matches!(&show.items[pos].content, Content::Group { group: g, .. } if g == group) {
                    return Err(format!("item {id:?} doesn't play group {group:?}"));
                }
                Some(pos)
            }
        };
        let lock = Lock { group: group.into(), slot: slot.map(Into::into) };
        let playing = self.start_member(&lock, 1).ok_or_else(|| format!("group {group:?} has nothing playable"))?;
        self.alert = None;
        self.break_in = None;
        self.take = None;
        self.rest = None;
        self.hold = false;
        self.current = Some(playing);
        self.idle_until = None;
        self.index = pos.or(self.index);
        self.lock = Some(lock);
        Ok(())
    }

    pub fn take(&mut self, content: Content) -> Result<(), String> {
        self.take_with(content, crate::source::Effects::default(), 1.0, None)
    }

    /// A take with effects. It has no end, so a CRT effect comes on but never switches off.
    /// `scale`: its own size, as an item's (× the show size). `smoothing`: as an item's
    /// (unset = its kind's).
    pub fn take_with(&mut self, content: Content, effects: crate::source::Effects, scale: f32, smoothing: Option<f32>) -> Result<(), String> {
        let take_smoothing = smoothing.unwrap_or_else(|| content.default_smoothing());
        let label = content.label(&self.store.read());
        let mut source = content.build(&self.cfg, &self.store).map_err(|e| format!("{e:#}"))?;
        if !effects.is_none() {
            source = Box::new(FxSource::open_ended(source, effects));
        }
        source.on_air();
        self.end_alert();
        self.take = Some(Playing { slot: None, item: None, visit: None, label, source, started: self.now(), take_scale: scale, take_smoothing });
        self.rest = None;
        Ok(())
    }

    /// Part of the calibration.
    pub fn set_rest_percent(&mut self, percent: f32) -> Result<(), String> {
        if !(0.0..=crate::show::MAX_REST_PERCENT).contains(&percent) {
            return Err(format!("rest must be 0 to {} %", crate::show::MAX_REST_PERCENT));
        }
        self.rest_percent = percent;
        Ok(())
    }

    /// Ends a take; the playlist moves on to its next item (locked to a group: the group's).
    pub fn release(&mut self) -> bool {
        if self.take.take().is_none() {
            return false;
        }
        if self.lock.is_some() { self.step_group(1) } else { self.step(1) };
        true
    }

    /// Holds on the item that's on, or lets the cycle carry on: from a hold, and from being
    /// locked to a group (whose item on air gets the rest of its time first).
    pub fn set_hold(&mut self, hold: bool) {
        let held = std::mem::replace(&mut self.hold, hold);
        if hold {
            return;
        }
        if self.lock.take().is_none() || held {
            self.restart_current();
        }
    }

    pub fn blackout(&self) -> bool {
        self.blackout
    }

    pub fn set_blackout(&mut self, blackout: bool) {
        if blackout {
            self.end_alert();
        }
        if self.blackout && !blackout {
            self.restart_current();
        }
        self.blackout = blackout;
    }

    pub fn now_playing(&self) -> NowPlaying {
        let now = self.now();
        let resting = self.rest.as_ref().filter(|_| self.take.is_none() && self.alert.is_none() && !self.blackout);
        let on = match self.take.as_ref().or(self.alert.as_ref()) {
            _ if self.blackout => None,
            Some(p) => Some(p),
            None if resting.is_some() => None,
            None => self.current.as_ref(),
        };
        let more_from = self.current.as_ref().and_then(|p| p.visit.as_ref()).filter(|v| v.left > 0 || self.lock.is_some());
        let next = match (resting, more_from) {
            (Some(r), _) if r.repeat => self.current.as_ref().map(|p| p.label.clone()),
            (_, Some(v)) => Some(format!("more from {}", v.name)),
            _ => self.peek(1).map(|(_, item)| item.content.label(&self.store.read())),
        };
        NowPlaying {
            blackout: self.blackout,
            hold: self.hold,
            locked: self.lock.as_ref().map(|l| l.group.clone()),
            take: self.take.as_ref().map(|t| t.label.clone()),
            item: self.current.as_ref().and_then(|p| p.slot.clone()),
            group: self.current.as_ref().and_then(|p| p.visit.as_ref().map(|v| v.name.clone())),
            member: self.current.as_ref().filter(|p| p.visit.is_some()).and_then(|p| p.item.as_ref().map(|i| i.id.clone())),
            label: match (on, resting) {
                (Some(p), _) => p.label.clone(),
                (None, Some(_)) => "resting (mirrors parked, laser off)".into(),
                (None, None) if self.blackout => "BLACKOUT".into(),
                (None, None) => "nothing playable".into(),
            },
            elapsed: on.map_or(0.0, |p| p.elapsed(now).as_secs_f32()),
            remaining: match resting {
                Some(r) => Some(r.until.saturating_duration_since(now).as_secs_f32()),
                None if self.take.is_some() || self.blackout => None,
                None if self.alert.is_some() => self.alert.as_ref().and_then(|a| a.remaining(now)),
                None => self.current.as_ref().and_then(|p| p.remaining(now)),
            },
            resting: resting.map(|r| r.until.saturating_duration_since(now).as_secs_f32()),
            rest_percent: self.rest_percent,
            next,
            ..Default::default()
        }
    }

    /// The self-check slide plays in the cycle only for its first `intro_minutes`; after
    /// that it comes on when a check fires.
    fn in_cycle(&self, item: &Item) -> bool {
        match &item.content {
            Content::Proprioception(c) => self.started.elapsed().as_secs_f32() < c.intro_minutes * 60.0,
            _ => true,
        }
    }

    /// Holds the first enabled self-check item's thresholds against the readings and cuts
    /// in with an alert when a check fires that hasn't been alerted on (or is due again).
    fn check_alerts(&mut self) -> bool {
        let Some(health) = self.health.clone() else { return false };
        let item = self.store.read().items.iter().find(|i| i.enabled && matches!(i.content, Content::Proprioception(_))).cloned();
        let Some(item) = item else {
            self.alerted.clear();
            return false;
        };
        let Content::Proprioception(checks) = &item.content else { return false };
        let checks = checks.clone().sanitized();
        let readings = health.readings();
        let firing: Vec<&'static str> = assess(&checks, &readings).into_iter().filter(|f| f.firing).map(|f| f.key).collect();
        let now = Instant::now();
        self.alerted.retain(|k, _| firing.contains(k));
        let again = Duration::from_secs_f32(checks.renotify_minutes * 60.0);
        let due = firing.iter().any(|k| match self.alerted.get(k) {
            None => true,
            Some(at) => checks.renotify_minutes > 0.0 && now.duration_since(*at) >= again,
        });
        if !due {
            return false;
        }
        for k in &firing {
            self.alerted.insert(k, now);
        }
        let mut source: Box<dyn Source> = Box::new(SelfCheck::new(&checks, Mode::Alert, Some(health), &self.cfg.text));
        if !item.effects.is_none() {
            source = Box::new(FxSource::new(source, item.effects.clone(), item.seconds, DEFAULT_SECONDS, MAX_AUTO_SECONDS));
        }
        source.on_air();
        let label = alert_label(&checks, &readings);
        eprintln!("self-check: {label}");
        // Over a break-in: that ends first, its time credited to what it covered.
        self.end_alert();
        self.alert = Some(Playing { slot: Some(item.id.clone()), item: Some(item), visit: None, label, source, started: self.now(), take_scale: 1.0, take_smoothing: crate::optimizer::SMOOTHEST });
        true
    }

    fn radio(&self) -> Option<Arc<RadioState>> {
        self.radio.clone().or_else(crate::sdr::get)
    }

    /// Cuts in with a Radio item whose channel has come alive: open for its `min_seconds`
    /// after at least `quiet_minutes` of quiet, once per transmission. Not when its channel
    /// is already what's playing.
    fn check_break_ins(&mut self) -> bool {
        let Some(radio) = self.radio() else { return false };
        let snap = radio.snapshot();
        if !matches!(snap.status, Status::Running) {
            return false;
        }
        let items: Vec<Item> = {
            let show = self.store.read();
            show.items
                .iter()
                .chain(show.groups.iter().flat_map(|g| g.items.iter()))
                .filter(|i| i.enabled && matches!(&i.content, Content::Radio(r) if r.break_in))
                .cloned()
                .collect()
        };
        let showing = match self.current.as_ref().and_then(|p| p.item.as_ref()).map(|i| &i.content) {
            Some(Content::Radio(r)) if self.rest.is_none() => if r.scan.is_some() { radio.latched() } else { Some(r.hz()) },
            _ => None,
        };
        for item in items {
            let Content::Radio(r) = &item.content else { continue };
            let r = r.clone().sanitized();
            let hz = r.hz();
            // (Scanning, a channel it has moved on from isn't known to be open any more.)
            let Some(c) = snap.channel(hz).filter(|_| snap.hears(hz)) else { continue };
            let Some(since) = c.open_since.filter(|_| c.open) else { continue };
            if since.elapsed().as_secs_f32() < r.min_seconds
                || c.quiet_before.unwrap_or_default().as_secs_f32() < r.quiet_minutes * 60.0
                || self.broke_in.get(&hz) == Some(&since)
            {
                continue;
            }
            self.broke_in.insert(hz, since);
            if showing == Some(hz) {
                continue;
            }
            let mut source = match item.content.build(&self.cfg, &self.store) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("break-in: {e:#}");
                    continue;
                }
            };
            if !item.effects.is_none() {
                source = Box::new(FxSource::open_ended(source, item.effects.clone()));
            }
            source.on_air();
            let label = format!("ON AIR: {}", r.title());
            eprintln!("break-in: {label}");
            self.alert = Some(Playing { slot: Some(item.id.clone()), item: Some(item), visit: None, label, source, started: self.now(), take_scale: 1.0, take_smoothing: crate::optimizer::SMOOTHEST });
            let secs = |s: f32| Duration::from_secs_f32(s);
            self.break_in = Some(BreakIn { hz, hang: secs(r.hang_seconds), max: secs(r.max_seconds), at: Instant::now() });
            return true;
        }
        false
    }

    /// A break-in ends `hang` after its channel goes quiet, at `max`, or if the receiver stops.
    fn break_in_over(&self) -> bool {
        let Some(b) = &self.break_in else { return true };
        if b.at.elapsed() >= b.max {
            return true;
        }
        let Some(snap) = self.radio().map(|r| r.snapshot()) else { return true };
        if !matches!(snap.status, Status::Running) {
            return true;
        }
        match snap.channel(b.hz) {
            Some(c) if c.open => false,
            Some(c) => c.quiet_since.is_none_or(|q| q.elapsed() >= b.hang),
            None => true,
        }
    }

    /// Takes the alert off; what it covered carries on from where it was.
    fn end_alert(&mut self) {
        self.break_in = None;
        let Some(a) = self.alert.take() else { return };
        let gap = a.elapsed(self.now());
        if let Some(p) = &mut self.current {
            p.started += gap;
        }
        if let Some(r) = &mut self.rest {
            r.until += gap;
        }
        if let Some(t) = &mut self.idle_until {
            *t += gap;
        }
    }

    fn restart_current(&mut self) {
        let now = self.now();
        if let Some(p) = &mut self.current {
            p.started = now;
        }
    }

    /// Builds a main item or group member as-is (the slot is the item itself).
    fn start(&self, item: Item) -> anyhow::Result<Playing> {
        let label = item.content.label(&self.store.read());
        let mut source = item.content.build(&self.cfg, &self.store)?;
        if !item.effects.is_none() {
            source = Box::new(FxSource::new(source, item.effects.clone(), item.seconds, DEFAULT_SECONDS, MAX_AUTO_SECONDS));
        }
        source.on_air();
        Ok(Playing { slot: Some(item.id.clone()), item: Some(item), visit: None, label, source, started: self.now(), take_scale: 1.0, take_smoothing: crate::optimizer::SMOOTHEST })
    }

    /// Starts a main-playlist item; a group slot starts a visit to its group.
    fn start_slot(&mut self, item: Item) -> anyhow::Result<Playing> {
        match &item.content {
            Content::Group { group, count } => self.start_visit(item.id.clone(), group, count.max(&1) - 1, item.scale),
            _ => self.start(item),
        }
    }

    /// Plays the group's next member under `slot`, with `left` more to come this visit.
    fn start_visit(&mut self, slot: String, group: &str, left: usize, scale: f32) -> anyhow::Result<Playing> {
        let (member, name) = self.pick(group, 1).ok_or_else(|| anyhow::anyhow!("group {group:?} has nothing playable"))?;
        let mut p = self.start(member)?;
        p.label = format!("{} · {name}", p.label);
        p.slot = Some(slot);
        p.visit = Some(Visit { group: group.into(), name, left, scale });
        Ok(p)
    }

    /// The locked group's next (or previous) member that builds, or None.
    fn start_member(&mut self, lock: &Lock, dir: isize) -> Option<Playing> {
        // As the playlist has it now: a slot since deleted is forgotten, its size with it.
        let (slot, scale, tries) = {
            let show = self.store.read();
            let slot = lock.slot.as_ref().and_then(|id| show.items.iter().find(|i| i.id == *id));
            (slot.map(|i| i.id.clone()), slot.map_or(1.0, |i| i.scale), show.group(&lock.group)?.items.len())
        };
        for _ in 0..tries {
            let (member, name) = self.pick(&lock.group, dir)?;
            let id = member.id.clone();
            match self.start(member) {
                Ok(mut p) => {
                    p.label = format!("{} · {name}", p.label);
                    p.slot = slot;
                    p.visit = Some(Visit { group: lock.group.clone(), name, left: 0, scale });
                    return Some(p);
                }
                Err(e) => eprintln!("skipping item {id:?}: {e:#}"),
            }
        }
        None
    }

    /// Locked to a group: on to its next (or previous) member. With nothing left in it to
    /// play, the lock ends and the playlist carries on.
    fn step_group(&mut self, dir: isize) -> bool {
        let Some(lock) = self.lock.take() else { return self.step(dir) };
        match self.start_member(&lock, dir) {
            Some(p) => {
                self.current = Some(p);
                self.lock = Some(lock);
                true
            }
            None => {
                eprintln!("group {:?} has nothing playable: back to the playlist", lock.group);
                self.step(dir)
            }
        }
    }

    /// The group's next member (or the one before, `dir` -1): in turn, or at random but
    /// never the same twice running.
    fn pick(&mut self, group: &str, dir: isize) -> Option<(Item, String)> {
        let show = self.store.read();
        let g = show.group(group)?;
        let candidates = g.playable(&show);
        let first = *candidates.first()?;
        let i = if g.shuffle {
            let last = self.rotation.get(group).copied();
            let pool: Vec<usize> = candidates.iter().copied().filter(|&i| candidates.len() == 1 || Some(i) != last).collect();
            let i = pool[(xorshift(&mut self.rng) % pool.len() as u64) as usize];
            self.rotation.insert(group.into(), i);
            i
        } else {
            let from = self.rotation.get(group).copied().unwrap_or(0);
            let i = if dir < 0 {
                // `from` is one past the member that's on.
                candidates.iter().copied().rev().find(|&i| i + 1 < from).or(candidates.last().copied()).unwrap_or(first)
            } else {
                candidates.iter().copied().find(|&i| i >= from).unwrap_or(first)
            };
            self.rotation.insert(group.into(), i + 1);
            i
        };
        Some((g.items[i].clone(), g.name.clone()))
    }

    /// The item has had its time: the next member of the group being visited (or locked
    /// to), or else the next playlist item.
    fn advance(&mut self) -> bool {
        if self.lock.is_some() {
            return self.step_group(1);
        }
        let visit = self.current.as_ref().and_then(|p| Some((p.slot.clone()?, p.visit.clone()?)));
        if let Some((slot, v)) = visit.filter(|(_, v)| v.left > 0) {
            if let Ok(p) = self.start_visit(slot, &v.group, v.left - 1, v.scale) {
                self.current = Some(p);
                return true;
            }
        }
        self.step(1)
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
            (item.enabled && item.content.playable(&show) && self.in_cycle(item)).then(|| (i, item.clone()))
        })
    }

    /// Moves to the next playable item that builds, skipping (and reporting) broken ones.
    fn step(&mut self, dir: isize) -> bool {
        let tries = self.store.read().items.len();
        for _ in 0..tries {
            let Some((pos, item)) = self.peek(dir) else { break };
            self.index = Some(pos);
            let id = item.id.clone();
            match self.start_slot(item) {
                Ok(p) => {
                    self.current = Some(p);
                    self.idle_until = None;
                    return true;
                }
                Err(e) => eprintln!("skipping item {id:?}: {e:#}"),
            }
        }
        let had = self.current.take().is_some();
        self.idle_until = Some(self.now() + IDLE_RETRY);
        had
    }

    /// Rebuilds or replaces what's playing if the show changed under it.
    fn follow_edits(&mut self) -> bool {
        let Some(cur) = &self.current else {
            self.idle_until = None;
            return false;
        };
        let Some(item) = cur.item.clone() else { return false };
        let (mut slot, mut visit, started) = (cur.slot.clone(), cur.visit.clone(), cur.started);
        // The slot must still be in the playlist and enabled; a group member must still be
        // in its group and enabled.
        let (pos, slot_ok, latest) = {
            let show = self.store.read();
            let pos = slot.as_ref().and_then(|id| show.items.iter().position(|i| i.id == *id));
            // Locked to a group, only the group matters: its slot may be skipped, or gone.
            // (Let go again, one locked to directly has no slot, and gets its time.)
            let slot_ok = self.lock.is_some() || slot.is_none() || pos.is_some_and(|p| show.items[p].enabled);
            let latest = match &visit {
                _ if !slot_ok => None,
                None => pos.map(|p| show.items[p].clone()),
                Some(v) => show.group(&v.group).and_then(|g| g.items.iter().find(|i| i.id == item.id)).filter(|i| i.enabled).cloned(),
            };
            (pos.map(|p| (p, show.items[p].scale)), slot_ok, latest)
        };
        if pos.is_none() && slot.take().is_some() && slot_ok {
            if let Some(c) = &mut self.current {
                c.slot = None;
            }
        }
        if let Some((p, slot_scale)) = pos {
            self.index = Some(p);
            // A resized group slot applies to the member already on.
            if let (Some(v), Some(c)) = (visit.as_mut(), self.current.as_mut()) {
                v.scale = slot_scale;
                if let Some(cv) = c.visit.as_mut() {
                    cv.scale = slot_scale;
                }
            }
        }
        if !slot_ok {
            return self.step(1);
        }
        let Some(latest) = latest else { return self.advance() };
        if latest == item {
            return false;
        }
        let rebuilt = match visit {
            None => self.start_slot(latest),
            Some(v) => self.start(latest).map(|mut p| {
                p.label = format!("{} · {}", p.label, v.name);
                p.slot = slot;
                p.visit = Some(v);
                p
            }),
        };
        match rebuilt {
            Ok(mut p) => {
                p.started = started;
                self.current = Some(p);
                true
            }
            Err(_) => self.advance(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::Vec2;
    use crate::show::Show;

    fn program(items: Vec<Item>) -> (Program, Arc<ShowStore>, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("hrv-program-test-{}-{:?}", std::process::id(), std::thread::current().id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = ShowStore::open(&dir).unwrap();
        store.update(|s| { *s = Show { items, ..Default::default() }; Ok(()) }).unwrap();
        (Program::new(store.clone(), Config::default()), store, dir)
    }

    fn with_groups(items: Vec<Item>, groups: Vec<crate::show::Group>) -> (Program, Arc<ShowStore>, std::path::PathBuf) {
        let (p, store, dir) = program(items);
        store.update(|s| { s.groups = groups; Ok(()) }).unwrap();
        (p, store, dir)
    }

    fn group(id: &str, shuffle: bool, members: &[&str]) -> crate::show::Group {
        crate::show::Group { id: id.into(), name: id.to_uppercase(), shuffle, items: members.iter().map(|m| text(m, 5.0)).collect() }
    }

    fn slot(id: &str, group: &str, count: usize) -> Item {
        Item { id: id.into(), enabled: true, seconds: 0.0, scale: 1.0, smoothing: None, effects: Default::default(), content: Content::Group { group: group.into(), count } }
    }

    /// What's on, by its text: "A", or "X · FUN" for a group member.
    fn label(p: &Program) -> String {
        p.now_playing().label
    }

    fn text(id: &str, seconds: f32) -> Item {
        Item { id: id.into(), enabled: true, seconds, scale: 1.0, smoothing: None, effects: Default::default(), content: Content::text(id.to_uppercase()) }
    }

    fn on(p: &Program) -> Option<String> {
        p.now_playing().item
    }

    #[test]
    fn cycles_skips_disabled_and_unplayable_and_wraps() {
        let mut off = text("b", 1.0);
        off.enabled = false;
        let orphan = Item { id: "c".into(), enabled: true, seconds: 1.0, scale: 1.0, smoothing: None, effects: Default::default(), content: Content::Countdown { event: "gone".into(), after_text: "X".into(), font: None } };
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
    fn takes_and_items_draw_at_their_own_size_times_the_show_size() {
        let (mut p, _store, dir) = program(vec![Item { scale: 0.5, ..text("a", 5.0) }]);
        p.set_scale(0.8).unwrap();
        p.update();
        let size = |p: &mut Program| p.active().map(|(_, _, s, _)| s).unwrap();
        assert!((size(&mut p) - 0.4).abs() < 1e-6, "playlist item: its 50 % × the show's 80 %");
        p.take_with(Content::text("T"), Default::default(), 0.25, None).unwrap();
        assert!((size(&mut p) - 0.2).abs() < 1e-6, "a take with a size: 25 % × 80 %");
        p.take(Content::text("T")).unwrap();
        assert!((size(&mut p) - 0.8).abs() < 1e-6, "a plain take: the show size");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn items_and_takes_are_smoothed_as_set_or_as_their_kind_is() {
        let svg = Item { content: Content::Svg { file: "x.svg".into() }, ..text("pic", 5.0) };
        assert_eq!(svg.smoothing(), 0.0, "pictures: sharp");
        assert_eq!(Item { content: Content::marquee("M"), ..text("m", 0.0) }.smoothing(), 0.5, "marquees: half way");
        let (mut p, _store, dir) = program(vec![Item { smoothing: Some(0.25), ..text("a", 5.0) }]);
        p.update();
        let smoothing = |p: &mut Program| p.active().map(|(_, _, _, s)| s).unwrap();
        assert_eq!(smoothing(&mut p), 0.25, "an item's own");
        p.take(Content::text("T")).unwrap();
        assert_eq!(smoothing(&mut p), crate::optimizer::SMOOTHEST, "a take: its kind's");
        p.take_with(Content::text("T"), Default::default(), 1.0, Some(0.0)).unwrap();
        assert_eq!(smoothing(&mut p), 0.0, "a take with its own");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn crt_items_switch_on_and_off_in_the_playlist() {
        use crate::source::Effects;
        let crt = Effects { crt: true, ..Default::default() };
        // Random with everything else set can only pick the CRT.
        let random = Effects { glitch: true, tear: true, ripple: true, scanline: true, sparkle: true, random: true, ..Default::default() };
        for fx in [crt, random] {
            let (mut p, _store, dir) = program(vec![Item { effects: fx.clone(), ..text("a", 2.0) }]);
            p.update();
            let mut size_at = |s: f32| {
                let (src, ..) = p.active().unwrap();
                let d = src.drawing(Duration::from_secs_f32(s));
                let (lo, hi) = d.paths.iter().flat_map(|q| &q.points).fold((Vec2::new(9.0, 9.0), Vec2::new(-9.0, -9.0)), |(lo, hi), v| {
                    (Vec2::new(lo.x.min(v.x), lo.y.min(v.y)), Vec2::new(hi.x.max(v.x), hi.y.max(v.y)))
                });
                (hi.x - lo.x).max(hi.y - lo.y)
            };
            assert!(size_at(0.05) < 0.03, "{fx:?}: on, from a dot");
            assert!(size_at(1.0) > 0.1, "{fx:?}: the picture");
            assert!(size_at(1.95) < 0.03, "{fx:?}: off, to a dot, as its 2 s end");
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn a_frozen_show_waits_and_resumes_from_the_same_point() {
        let (mut p, _store, dir) = program(vec![text("a", 0.2), text("b", 5.0)]);
        p.update();
        std::thread::sleep(Duration::from_millis(100));
        p.set_frozen(true);
        let at = p.now_playing().elapsed;
        std::thread::sleep(Duration::from_millis(250));
        assert!(!p.update(), "nothing advances while frozen");
        assert_eq!(on(&p).as_deref(), Some("a"), "still on the item, though its 0.2 s have passed");
        assert_eq!(p.now_playing().elapsed, at, "its clock stood still");
        assert!(p.active().is_some(), "and it's still drawn (the same frame)");
        p.set_frozen(false);
        let resumed = p.now_playing().elapsed;
        assert!((resumed - at).abs() < 0.02, "resumed at {resumed}, frozen at {at}");
        std::thread::sleep(Duration::from_millis(150));
        p.update();
        assert_eq!(on(&p).as_deref(), Some("b"), "then it finishes its time and moves on");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rests_between_items_for_the_set_share_of_time() {
        let (mut p, _store, dir) = program(vec![text("a", 0.2), text("b", 5.0)]);
        p.set_rest_percent(50.0).unwrap();
        p.update();
        std::thread::sleep(Duration::from_millis(220));
        assert!(p.update(), "item over: rest starts");
        assert!(p.active().is_none(), "dark while resting");
        let np = p.now_playing();
        assert!(np.resting.unwrap() > 0.1, "about as long as the item ran: {:?}", np.resting);
        assert_eq!(np.next.as_deref(), Some("B"));
        std::thread::sleep(Duration::from_millis(100));
        assert!(!p.update(), "still resting");
        std::thread::sleep(Duration::from_millis(150));
        assert!(p.update());
        assert_eq!(on(&p).as_deref(), Some("b"));
        assert!(p.set_rest_percent(95.0).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn hold_repeats_the_item_with_rests_and_dj_actions_cut_rest_short() {
        let (mut p, _store, dir) = program(vec![text("a", 0.1), text("b", 5.0)]);
        p.set_rest_percent(50.0).unwrap();
        p.update();
        p.set_hold(true);
        std::thread::sleep(Duration::from_millis(120));
        p.update();
        assert!(p.active().is_none(), "held item rests too");
        std::thread::sleep(Duration::from_millis(150));
        p.update();
        assert_eq!(on(&p).as_deref(), Some("a"), "then repeats");
        assert!(p.active().is_some());
        std::thread::sleep(Duration::from_millis(120));
        p.update();
        assert!(p.active().is_none());
        p.next();
        assert_eq!(on(&p).as_deref(), Some("b"));
        assert!(p.active().is_some(), "next skips the rest");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn group_slot_plays_the_next_member_each_time_round() {
        let (mut p, _s, dir) = with_groups(vec![text("a", 5.0), slot("g", "fun", 1), text("b", 5.0)], vec![group("fun", false, &["x", "y"])]);
        p.update();
        let mut seen = vec![label(&p)];
        for _ in 0..8 {
            p.next();
            seen.push(label(&p));
        }
        assert_eq!(seen, ["A", "X · FUN", "B", "A", "Y · FUN", "B", "A", "X · FUN", "B"]);
        p.prev();
        assert_eq!(on(&p).as_deref(), Some("g"), "slot id reported while a member plays");
        assert_eq!(p.now_playing().group.as_deref(), Some("FUN"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn group_slot_count_plays_several_members_per_visit() {
        let (mut p, _s, dir) = with_groups(vec![text("a", 5.0), slot("g", "fun", 2)], vec![group("fun", false, &["x", "y", "z"])]);
        p.update();
        let mut seen = vec![label(&p)];
        for _ in 0..6 {
            if p.now_playing().group.is_some() && seen.len() == 2 {
                assert_eq!(p.now_playing().next.as_deref(), Some("more from FUN"));
            }
            p.next();
            seen.push(label(&p));
        }
        assert_eq!(seen, ["A", "X · FUN", "Y · FUN", "A", "Z · FUN", "X · FUN", "A"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn locked_to_a_group_only_its_members_play_until_let_go() {
        let quick = |id: &str, members: &[&str]| {
            let mut g = group(id, false, members);
            g.items.iter_mut().for_each(|i| i.seconds = 0.05);
            g
        };
        let (mut p, store, dir) = with_groups(vec![text("a", 5.0), slot("g", "fun", 1), text("b", 5.0)], vec![quick("fun", &["x", "y", "z"]), group("empty", false, &[])]);
        let wait = |p: &mut Program| { std::thread::sleep(Duration::from_millis(60)); p.update(); };
        p.update();
        assert!(p.play_group("empty", None).is_err() && p.play_group("nope", None).is_err() && p.play_group("fun", Some("a")).is_err());
        assert_eq!(label(&p), "A", "a group that can't play leaves things as they were");
        // Straight from the group: its members cycle, each for its own time.
        p.set_hold(true);
        p.play_group("fun", None).unwrap();
        let np = p.now_playing();
        assert_eq!((np.locked.as_deref(), np.hold, np.item, np.next.as_deref()), (Some("fun"), false, None, Some("more from FUN")));
        let mut seen = vec![label(&p)];
        for _ in 0..4 {
            wait(&mut p);
            seen.push(label(&p));
        }
        assert_eq!(seen, ["X · FUN", "Y · FUN", "Z · FUN", "X · FUN", "Y · FUN"]);
        // Next and previous stay in it, both ways round the end.
        p.prev();
        assert_eq!(label(&p), "X · FUN");
        p.prev();
        assert_eq!(label(&p), "Z · FUN");
        p.next();
        assert_eq!(label(&p), "X · FUN");
        // A take over it gives way to the group again, and a hold stays on one member.
        p.take(Content::text("TAKE")).unwrap();
        p.release();
        assert_eq!(label(&p), "Y · FUN");
        p.hold = true;
        wait(&mut p);
        assert_eq!(label(&p), "Y · FUN", "held");
        p.hold = false;
        // Let go: this one gets its time, then the playlist carries on after A.
        p.set_hold(false);
        assert_eq!((label(&p).as_str(), p.now_playing().locked), ("Y · FUN", None));
        wait(&mut p);
        assert_eq!(on(&p).as_deref(), Some("g"), "the item after the one it left");
        // From the playlist's slot, at the slot's size; the playlist goes on after the slot.
        store.update(|s| { s.items[1].scale = 0.5; Ok(()) }).unwrap();
        p.play_group("fun", Some("g")).unwrap();
        assert_eq!(p.now_playing().item.as_deref(), Some("g"));
        assert_eq!(p.active().unwrap().2, 0.5);
        wait(&mut p);
        assert_eq!((on(&p).as_deref(), p.now_playing().locked.as_deref()), (Some("g"), Some("fun")));
        p.set_hold(false);
        wait(&mut p);
        assert_eq!(label(&p), "B");
        // Playing something else ends it.
        p.play_group("fun", Some("g")).unwrap();
        p.play("a").unwrap();
        assert_eq!((label(&p).as_str(), p.now_playing().locked), ("A", None));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_locked_group_follows_edits_and_lets_go_when_emptied() {
        let (mut p, store, dir) = with_groups(vec![slot("g", "fun", 1), text("b", 5.0)], vec![group("fun", false, &["x", "y"])]);
        p.update();
        p.play_group("fun", Some("g")).unwrap();
        assert_eq!(label(&p), "Y · FUN");
        store.update(|s| { s.items[0].enabled = false; Ok(()) }).unwrap();
        p.update();
        assert_eq!((label(&p).as_str(), on(&p).as_deref()), ("Y · FUN", Some("g")), "its slot skipped: still locked");
        store.update(|s| { s.items.remove(0); s.groups[0].items[1].content = Content::text("NEW"); Ok(()) }).unwrap();
        p.update();
        assert_eq!((label(&p).as_str(), on(&p)), ("NEW · FUN", None), "its slot deleted, its item edited");
        store.update(|s| { s.groups[0].items.remove(1); Ok(()) }).unwrap();
        p.update();
        assert_eq!(label(&p), "X · FUN", "the member on air deleted: the next one");
        store.update(|s| { s.groups[0].items[0].enabled = false; Ok(()) }).unwrap();
        p.update();
        assert_eq!((label(&p).as_str(), p.now_playing().locked), ("B", None), "nothing left: the playlist");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn shuffled_group_never_repeats_back_to_back_and_uses_everything() {
        let (mut p, _s, dir) = with_groups(vec![slot("g", "fun", 1)], vec![group("fun", true, &["x", "y", "z"])]);
        p.update();
        let mut seen = vec![label(&p)];
        for _ in 0..40 {
            p.next();
            seen.push(label(&p));
        }
        assert!(seen.windows(2).all(|w| w[0] != w[1]), "{seen:?}");
        for m in ["X", "Y", "Z"] {
            assert!(seen.iter().any(|l| l.starts_with(m)), "{m} never played");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn empty_or_all_disabled_groups_are_skipped() {
        let mut off = group("off", false, &["x"]);
        off.items[0].enabled = false;
        let (mut p, _s, dir) = with_groups(
            vec![text("a", 5.0), slot("g1", "empty", 1), slot("g2", "off", 1), slot("g3", "missing", 1)],
            vec![group("empty", false, &[]), off],
        );
        p.update();
        p.next();
        assert_eq!(label(&p), "A");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn follows_edits_to_a_playing_group_member() {
        let (mut p, store, dir) = with_groups(vec![slot("g", "fun", 1), text("b", 5.0)], vec![group("fun", false, &["x", "y"])]);
        p.update();
        assert_eq!(label(&p), "X · FUN");
        store.update(|s| { s.groups[0].items[0].content = Content::text("NEW"); Ok(()) }).unwrap();
        assert!(p.update());
        assert_eq!(label(&p), "NEW · FUN");
        store.update(|s| { s.groups[0].items.remove(0); Ok(()) }).unwrap();
        assert!(p.update());
        assert_eq!(label(&p), "B", "member deleted: the cycle moves on");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn size_multiplies_show_slot_and_member() {
        let (mut p, store, dir) = with_groups(vec![slot("g", "fun", 1), text("b", 5.0)], vec![group("fun", false, &["x"])]);
        store
            .update(|s| {
                s.items[0].scale = 0.5;
                s.items[1].scale = 1.5;
                s.groups[0].items[0].scale = 0.8;
                Ok(())
            })
            .unwrap();
        p.update();
        assert!((p.active().unwrap().2 - 0.4).abs() < 1e-6, "slot 0.5 × member 0.8");
        p.set_scale(0.5).unwrap();
        assert!((p.active().unwrap().2 - 0.2).abs() < 1e-6, "× show 0.5");
        store.update(|s| { s.items[0].scale = 1.0; Ok(()) }).unwrap();
        p.update();
        assert!((p.active().unwrap().2 - 0.4).abs() < 1e-6, "resized slot applies to the member on air");
        p.next();
        assert!((p.active().unwrap().2 - 0.75).abs() < 1e-6, "b: 1.5 × 0.5");
        p.take(Content::Pattern { name: "ilda".into() }).unwrap();
        assert!((p.active().unwrap().2 - 0.5).abs() < 1e-6, "takes use the show size only");
        assert!(p.set_scale(1.5).is_err());
        assert!(p.set_scale(0.05).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn follows_edits_to_the_playing_item() {
        let (mut p, store, dir) = program(vec![text("a", 5.0), text("b", 5.0)]);
        p.update();
        store.update(|s| { s.items[0].content = Content::text("CHANGED"); Ok(()) }).unwrap();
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

    fn self_check(id: &str, seconds: f32, intro_minutes: f32) -> Item {
        let checks = crate::health::Checks { intro_minutes, disk_percent: 0.0, memory_percent: 0.0, ..Default::default() };
        Item { id: id.into(), enabled: true, seconds, scale: 1.0, smoothing: None, effects: Default::default(), content: Content::Proprioception(checks) }
    }

    /// A monitor whose CPU reads `temp` °C (the default threshold is 75).
    fn with_health(p: &mut Program, temp: f32) -> Arc<Mutex<crate::power::Report>> {
        let power = Arc::new(Mutex::new(crate::power::Report { available: true, temp_c: Some(temp), ..Default::default() }));
        p.health = Some(Arc::new(Health::new(power.clone())));
        power
    }

    fn set_temp(power: &Arc<Mutex<crate::power::Report>>, temp: f32) {
        power.lock().unwrap().temp_c = Some(temp);
    }

    use std::sync::Mutex;

    #[test]
    fn the_self_check_is_in_the_cycle_only_for_its_intro() {
        let (mut p, store, dir) = program(vec![self_check("s", 1.0, 30.0), text("a", 1.0)]);
        with_health(&mut p, 50.0);
        p.update();
        assert_eq!(on(&p).as_deref(), Some("s"), "in the cycle at startup");
        assert_eq!(p.active().unwrap().0.name(), "self-check");
        store.update(|s| { s.items[0] = self_check("s", 1.0, 0.0); Ok(()) }).unwrap();
        p.update();
        p.next();
        assert_eq!(on(&p).as_deref(), Some("a"));
        p.next();
        assert_eq!(on(&p).as_deref(), Some("a"), "intro over: out of the cycle");
        p.play("s").unwrap();
        assert_eq!(on(&p).as_deref(), Some("s"), "the DJ can still play it");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_firing_check_cuts_in_then_the_item_resumes_where_it_was() {
        let (mut p, _store, dir) = program(vec![text("a", 5.0), self_check("s", 0.2, 0.0)]);
        let power = with_health(&mut p, 50.0);
        p.update();
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(label(&p), "A");
        set_temp(&power, 80.0);
        p.last_check = None;
        assert!(p.update(), "the check fires: the alert cuts in");
        assert_eq!(label(&p), "ALERT: CPU HOT 80C");
        assert_eq!(p.active().unwrap().0.name(), "self-check:alert");
        assert_eq!(on(&p).as_deref(), Some("a"), "the playlist position is kept");
        let held = p.current.as_ref().unwrap().elapsed(p.now());
        std::thread::sleep(Duration::from_millis(250));
        assert!(p.update(), "the alert has had its time");
        assert_eq!(label(&p), "A");
        let resumed = p.now_playing().elapsed;
        assert!((resumed - held.as_secs_f32()).abs() < 0.05, "a's clock was held: {resumed} vs {:?}", held);
        p.last_check = None;
        p.update();
        assert_eq!(label(&p), "A", "still firing, but already alerted on");
        // It clears, then fires again: a fresh alert.
        set_temp(&power, 60.0);
        p.last_check = None;
        p.update();
        set_temp(&power, 81.0);
        p.last_check = None;
        p.update();
        assert_eq!(label(&p), "ALERT: CPU HOT 81C");
        p.next();
        assert_eq!(label(&p), "A", "a DJ action dismisses it");
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn radio_item(id: &str, quiet_minutes: f32) -> Item {
        let r = crate::source::radio::RadioItem { name: "FOX".into(), freq_mhz: 146.565, break_in: true, quiet_minutes, hang_seconds: 0.2, max_seconds: 5.0, ..Default::default() };
        Item { id: id.into(), enabled: true, seconds: 10.0, scale: 1.0, smoothing: None, effects: Default::default(), content: Content::Radio(r) }
    }

    /// A receiver running with the fox channel: `open` for `open_for`, after `quiet` of quiet.
    fn radio_with(p: &mut Program) -> Arc<RadioState> {
        let radio = RadioState::standalone();
        radio.update(|s| {
            s.status = Status::Running;
            s.channels = vec![crate::sdr::ChannelState { hz: 146_565_000, ..Default::default() }];
        });
        p.radio = Some(radio.clone());
        radio
    }

    fn key(radio: &RadioState, open_for: Duration, quiet: Duration) {
        radio.update(|s| {
            let c = &mut s.channels[0];
            let since = Instant::now() - open_for;
            (c.open, c.open_since, c.quiet_since, c.quiet_before) = (true, Some(since), None, Some(quiet));
        });
    }

    fn unkey(radio: &RadioState) {
        radio.update(|s| {
            let c = &mut s.channels[0];
            (c.open, c.open_since, c.quiet_since) = (false, None, Some(Instant::now()));
        });
    }

    fn tick(p: &mut Program) -> bool {
        (p.last_radio, p.last_check) = (None, None);
        p.update()
    }

    #[test]
    fn a_channel_coming_alive_after_quiet_breaks_in_and_the_item_resumes() {
        let (mut p, _store, dir) = program(vec![text("a", 5.0), radio_item("fox", 5.0)]);
        let radio = radio_with(&mut p);
        p.update();
        assert_eq!(label(&p), "A");
        // A kerchunk: under min_seconds, nothing.
        key(&radio, Duration::from_millis(300), Duration::from_secs(600));
        assert!(!tick(&mut p));
        // Long enough, after ten quiet minutes: it breaks in.
        key(&radio, Duration::from_secs(2), Duration::from_secs(600));
        let held = p.current.as_ref().unwrap().elapsed(p.now());
        assert!(tick(&mut p));
        assert_eq!(label(&p), "ON AIR: FOX 146.565");
        assert_eq!(on(&p).as_deref(), Some("a"), "the playlist position is kept");
        // Still keyed: it stays.
        std::thread::sleep(Duration::from_millis(100));
        assert!(!tick(&mut p));
        // Unkeyed: it hangs on, then ends, and the item carries on.
        unkey(&radio);
        assert!(!tick(&mut p), "hang time");
        std::thread::sleep(Duration::from_millis(250));
        assert!(tick(&mut p));
        assert_eq!(label(&p), "A");
        assert!((p.now_playing().elapsed - held.as_secs_f32()).abs() < 0.05);
        // The next transmission comes after only a moment's quiet: no break-in.
        key(&radio, Duration::from_secs(2), Duration::from_secs(5));
        assert!(!tick(&mut p));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn break_ins_rank_below_the_self_check_and_once_per_transmission() {
        let (mut p, _store, dir) = program(vec![text("a", 5.0), self_check("s", 0.2, 0.0), radio_item("fox", 0.0)]);
        let power = with_health(&mut p, 50.0);
        let radio = radio_with(&mut p);
        p.update();
        key(&radio, Duration::from_secs(2), Duration::ZERO);
        assert!(tick(&mut p), "quiet_minutes 0: every transmission");
        assert_eq!(label(&p), "ON AIR: FOX 146.565");
        // A check fires: the alert takes over from the break-in.
        set_temp(&power, 80.0);
        assert!(tick(&mut p));
        assert_eq!(label(&p), "ALERT: CPU HOT 80C");
        // The alert ends; the same transmission doesn't break in again.
        std::thread::sleep(Duration::from_millis(250));
        assert!(tick(&mut p));
        assert_eq!(label(&p), "A");
        assert!(!tick(&mut p));
        // A DJ action dismisses a break-in.
        key(&radio, Duration::from_secs(3), Duration::ZERO);
        assert!(tick(&mut p));
        p.next();
        assert!(!label(&p).starts_with("ON AIR"));
        // Its own item playing: no break-in over itself.
        p.play("fox").unwrap();
        key(&radio, Duration::from_secs(4), Duration::ZERO);
        tick(&mut p);
        assert_eq!(label(&p), "radio FOX 146.565");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn no_alert_over_a_blackout_or_a_take_but_it_comes_after() {
        let (mut p, _store, dir) = program(vec![text("a", 5.0), self_check("s", 0.2, 0.0)]);
        with_health(&mut p, 80.0);
        p.set_blackout(true);
        p.update();
        assert_eq!(label(&p), "BLACKOUT");
        p.take(Content::text("T")).unwrap();
        p.set_blackout(false);
        p.last_check = None;
        p.update();
        assert_eq!(label(&p), "T", "a take isn't interrupted");
        p.release();
        p.last_check = None;
        p.update();
        assert_eq!(label(&p), "ALERT: CPU HOT 80C", "then the alert, which hadn't been shown yet");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn without_a_self_check_item_or_with_it_disabled_nothing_cuts_in() {
        let mut off = self_check("s", 0.2, 0.0);
        off.enabled = false;
        let (mut p, _store, dir) = program(vec![text("a", 5.0), off]);
        with_health(&mut p, 90.0);
        p.update();
        p.last_check = None;
        p.update();
        assert_eq!(label(&p), "A");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
