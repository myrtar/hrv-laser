//! The self-check slide: the show's readings on itself (`crate::health`), two lines a page.
//! As a baseline it lists the version, the panel's address and every enabled check; as an
//! alert, only the checks that are firing. The text is refreshed at each page turn.

use std::sync::Arc;
use std::time::Duration;

use super::live::BlockCache;
use super::{Source, TextConfig};
use crate::geom::Drawing;
use crate::health::{assess, Checks, Health, Readings};

const LINES_PER_PAGE: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Baseline,
    Alert,
}

pub struct SelfCheck {
    checks: Checks,
    mode: Mode,
    health: Option<Arc<Health>>,
    cfg: TextConfig,
    cache: BlockCache,
    /// Pages, fixed in number when it went on (so its length is known), text refreshed.
    pages: Vec<Vec<String>>,
    page: Option<usize>,
}

impl SelfCheck {
    pub fn new(checks: &Checks, mode: Mode, health: Option<Arc<Health>>, cfg: &TextConfig) -> Self {
        let mut s = Self { checks: checks.clone().sanitized(), mode, health, cfg: cfg.clone(), cache: BlockCache::default(), pages: Vec::new(), page: None };
        s.pages = s.fresh_pages();
        s
    }

    fn readings(&self) -> Readings {
        self.health.as_ref().map(|h| h.readings()).unwrap_or_default()
    }

    fn fresh_pages(&self) -> Vec<Vec<String>> {
        pages(&self.checks, self.mode, &self.readings())
    }
}

/// The lines, two to a page.
pub fn pages(checks: &Checks, mode: Mode, r: &Readings) -> Vec<Vec<String>> {
    let found = assess(checks, r);
    let mut lines: Vec<String> = Vec::new();
    match mode {
        Mode::Baseline => {
            lines.push(format!("HRV V{}", env!("CARGO_PKG_VERSION")));
            lines.push(r.address.clone().unwrap_or_else(|| if r.monitored { "NO ADDRESS".into() } else { "SELF-CHECK".into() }));
            lines.extend(found.into_iter().map(|f| f.line));
        }
        Mode::Alert => lines.extend(found.into_iter().filter(|f| f.firing).map(|f| f.line)),
    }
    if lines.is_empty() {
        lines.push("ALL CLEAR".into());
    }
    lines.chunks(LINES_PER_PAGE).map(<[String]>::to_vec).collect()
}

impl Source for SelfCheck {
    fn name(&self) -> String {
        match self.mode {
            Mode::Baseline => "self-check".into(),
            Mode::Alert => "self-check:alert".into(),
        }
    }

    fn drawing(&mut self, t: Duration) -> Drawing {
        let n = self.pages.len().max(1);
        let i = ((t.as_secs_f32() / self.checks.page_seconds) as usize).min(n - 1);
        if self.page != Some(i) {
            self.page = Some(i);
            // Live values, but never more pages than were promised.
            let fresh = self.fresh_pages();
            if let Some(p) = fresh.get(i).or(fresh.last()) {
                if i < self.pages.len() {
                    self.pages[i] = p.clone();
                }
            }
        }
        let lines = self.pages.get(i).cloned().unwrap_or_default();
        self.cache.get(lines, &self.cfg)
    }

    fn on_air(&mut self) {
        self.pages = self.fresh_pages();
        self.page = None;
    }

    fn duration(&self) -> Option<Duration> {
        Some(Duration::from_secs_f32(self.pages.len().max(1) as f32 * self.checks.page_seconds))
    }

    fn finished(&self, t: Duration) -> bool {
        self.duration().is_some_and(|d| t >= d)
    }
}

/// What the alert says, in one line, for the panel.
pub fn alert_label(checks: &Checks, r: &Readings) -> String {
    let lines: Vec<String> = assess(checks, r).into_iter().filter(|f| f.firing).map(|f| f.line).collect();
    format!("ALERT: {}", lines.join(" · "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn baseline_pages_lead_with_version_and_address_alerts_only_what_fires() {
        let r = Readings { monitored: true, temp_c: Some(80.0), power_known: true, address: Some("10.42.0.1".into()), ..Default::default() };
        let c = Checks { disk_percent: 0.0, memory_percent: 0.0, ..Default::default() };
        let base = pages(&c, Mode::Baseline, &r);
        assert_eq!(base[0], [format!("HRV V{}", env!("CARGO_PKG_VERSION")), "10.42.0.1".into()]);
        assert_eq!(base[1], ["CPU HOT 80C", "POWER OK"]);
        assert_eq!(pages(&c, Mode::Alert, &r), [vec!["CPU HOT 80C".to_string()]]);
        assert_eq!(alert_label(&c, &r), "ALERT: CPU HOT 80C");
    }

    #[test]
    fn runs_one_pass_of_its_pages_and_draws_each() {
        let mut s = SelfCheck::new(&Checks::default(), Mode::Baseline, None, &TextConfig::default());
        // No monitor: the header page and "NOT MONITORED".
        assert_eq!(s.duration(), Some(Duration::from_secs(6)));
        assert!(!s.drawing(Duration::ZERO).paths.is_empty());
        assert!(!s.drawing(Duration::from_secs(4)).paths.is_empty());
        assert!(s.finished(Duration::from_secs(6)) && !s.finished(Duration::from_secs(5)));
    }
}
