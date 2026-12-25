//! The API slide: values from a web API's answer, in lines of text. The fetching is
//! done in the background (`crate::fetch`); this picks the value and draws it, live.

use std::sync::Arc;
use std::time::Duration;

use anyhow::bail;
use serde::{Deserialize, Serialize};

use super::live::BlockCache;
use super::text::Text;
use super::{Source, TextConfig};
use crate::fetch::{redacted, Fetcher, Reading, Request, VALUE_MAX};
use crate::font::FontName;
use crate::geom::Drawing;
use crate::show::{clean_text, TEXT_MAX};

/// Where the first value goes in the text; `{1}` is the same, `{2}` the next.
pub const PLACEHOLDER: &str = "{}";
/// Values one slide takes besides the first.
pub const MORE_MAX: usize = 7;
pub const MAX_HEADERS: usize = 8;
pub const URL_MAX: usize = 2000;
pub const PATH_MAX: usize = 200;
pub const EVERY_RANGE: std::ops::RangeInclusive<u32> = 15..=86_400;

/// Another value from the same answer.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Pick {
    pub path: String,
    pub decimals: Option<u8>,
}

impl Pick {
    fn cleaned(&self) -> anyhow::Result<Self> {
        let path = self.path.trim().to_string();
        if path.chars().count() > PATH_MAX || path.chars().any(char::is_control) {
            bail!("the path is too long, or has control characters");
        }
        crate::fetch::check_path(&path).map_err(anyhow::Error::msg)?;
        Ok(Self { path, decimals: self.decimals.map(|d| d.min(6)) })
    }
}

/// An API item's settings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ApiItem {
    /// An http or https URL, answering JSON (or plain text).
    pub url: String,
    /// `Name: value` lines sent with it, e.g. an API key.
    pub headers: Vec<String>,
    /// The value in the answer: `current.temperature_2m`, `data[0].name`, `list[-1].x`;
    /// `list[*].x` for every entry's; empty for the whole answer (a plain-text one's first line).
    pub path: String,
    /// More values, `{2}`, `{3}`, … in the text.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub more: Vec<Pick>,
    /// The words around it, `{}` standing for the value; | or a new line starts a line.
    /// With no `{}` or `{1}`, `{2}`, …, the values get a line each under the text.
    pub text: String,
    /// Rounds a number to this many decimals.
    pub decimals: Option<u8>,
    /// Scrolls it across once instead, for text too long to stand still (a headline).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub scroll: bool,
    /// How often to fetch it.
    pub every_seconds: u32,
    /// "laser" or "hershey"; unset = `[text] font`.
    pub font: Option<FontName>,
}

impl Default for ApiItem {
    fn default() -> Self {
        Self { url: String::new(), headers: Vec::new(), path: String::new(), more: Vec::new(), text: PLACEHOLDER.into(), decimals: None, scroll: false, every_seconds: 300, font: None }
    }
}

impl ApiItem {
    /// Checked for the show: an http(s) URL, well-formed headers and path, limits applied.
    pub fn cleaned(mut self) -> anyhow::Result<Self> {
        let (url, headers) = clean_request(&self.url, &self.headers)?;
        (self.url, self.headers) = (url, headers);
        let first = Pick { path: self.path, decimals: self.decimals }.cleaned()?;
        (self.path, self.decimals) = (first.path, first.decimals);
        if self.more.len() > MORE_MAX {
            bail!("a slide takes {} values at most", MORE_MAX + 1);
        }
        self.more = self.more.iter().map(Pick::cleaned).collect::<anyhow::Result<_>>()?;
        self.text = if self.text.trim().is_empty() { PLACEHOLDER.into() } else { clean_text(&self.text, TEXT_MAX, true, "text")? };
        self.every_seconds = self.every_seconds.clamp(*EVERY_RANGE.start(), *EVERY_RANGE.end());
        Ok(self)
    }

    pub fn request(&self) -> Request {
        Request { url: self.url.clone(), headers: self.headers.clone() }
    }

    /// For the playlist: the host and what's picked, no keys.
    pub fn title(&self) -> String {
        let host = redacted(&self.url).split("://").nth(1).unwrap_or(&self.url).split('/').next().unwrap_or("");
        let more = if self.more.is_empty() { String::new() } else { format!(" +{}", self.more.len()) };
        if self.path.is_empty() { format!("api {host}{more}") } else { format!("api {host}: {}{more}", self.path) }
    }

    /// The lines to draw for the values' readings, the first value's first.
    pub fn lines(&self, readings: &[Reading]) -> Vec<String> {
        if readings.iter().all(|r| *r == Reading::Waiting) {
            return vec!["LOADING".into()];
        }
        if !readings.iter().any(|r| matches!(r, Reading::Value(_))) {
            return vec!["NO DATA".into()];
        }
        // One value missing from a good answer doesn't take the others down.
        let values: Vec<&str> = readings.iter().map(|r| if let Reading::Value(v) = r { v } else { "-" }).collect();
        let mut used = false;
        let mut lines: Vec<String> = self.text.split(['\n', '|']).map(|l| fill(l.trim(), &values, &mut used)).collect();
        if !used {
            lines.extend(values.iter().map(|v| v.to_string()));
        }
        lines.retain(|l| !l.trim().is_empty());
        if lines.is_empty() {
            lines.push("-".into());
        }
        lines
    }
}

/// `text` with `{}`, `{1}`, `{2}`, … replaced, in one pass: a value that itself has `{2}` in
/// it stays as it came. A number past the last value is left as typed.
fn fill(text: &str, values: &[&str], used: &mut bool) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        let value = rest[open..].find('}').and_then(|n| {
            let n_text = &rest[open + 1..open + n];
            let i = if n_text.is_empty() { 1 } else { n_text.parse::<usize>().ok()? };
            Some((values.get(i.checked_sub(1)?)?, open + n + 1))
        });
        match value {
            Some((v, end)) => {
                out.push_str(&rest[..open]);
                out.push_str(v);
                *used = true;
                rest = &rest[end..];
            }
            None => {
                out.push_str(&rest[..=open]);
                rest = &rest[open + 1..];
            }
        }
    }
    out + rest
}

/// A request's URL and headers, checked: http or https only, `Name: value` headers.
pub fn clean_request(url: &str, headers: &[String]) -> anyhow::Result<(String, Vec<String>)> {
    let url = url.trim().to_string();
    let lower = url.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) || url.len() < 10 {
        bail!("the URL has to start http:// or https://");
    }
    if url.len() > URL_MAX || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        bail!("the URL is too long, or has spaces in it (spaces go in as %20)");
    }
    let headers: Vec<String> = headers.iter().map(|h| h.trim().to_string()).filter(|h| !h.is_empty()).collect();
    if headers.len() > MAX_HEADERS {
        bail!("{} headers; the limit is {MAX_HEADERS}", headers.len());
    }
    for h in &headers {
        let token = |c: char| c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(c);
        let ok = h.split_once(':').is_some_and(|(name, _)| !name.is_empty() && name.chars().all(token));
        if !ok || h.len() > 1000 || h.chars().any(char::is_control) {
            bail!("a header has to read Name: value ({:?} doesn't)", h.chars().take(40).collect::<String>());
        }
    }
    Ok((url, headers))
}

pub struct Api {
    item: ApiItem,
    fetcher: Option<Arc<Fetcher>>,
    cfg: TextConfig,
    cache: BlockCache,
    /// A scrolling slide's text, as it was when the slide came up: changing it mid-pass would
    /// make it jump.
    marquee: Option<Text>,
}

impl Api {
    pub fn new(item: &ApiItem, fetcher: Option<Arc<Fetcher>>, cfg: &TextConfig) -> Self {
        let mut api = Self { item: item.clone(), fetcher, cfg: cfg.clone(), cache: BlockCache::default(), marquee: None };
        if item.scroll {
            let text: String = api.item.lines(&api.readings()).join("   ").chars().take(TEXT_MAX).collect();
            api.marquee = Some(Text::new(&text, true, cfg));
        }
        api
    }

    fn readings(&self) -> Vec<Reading> {
        let max = if self.item.scroll { TEXT_MAX } else { VALUE_MAX };
        let first = (&self.item.path, self.item.decimals);
        let picks = std::iter::once(first).chain(self.item.more.iter().map(|p| (&p.path, p.decimals)));
        let req = self.item.request();
        picks.map(|(path, decimals)| self.fetcher.as_ref().map_or(Reading::Waiting, |f| f.reading(&req, path, decimals, max))).collect()
    }
}

impl Source for Api {
    fn name(&self) -> String {
        self.item.title()
    }

    fn drawing(&mut self, t: Duration) -> Drawing {
        if let Some(m) = &mut self.marquee {
            return m.drawing(t);
        }
        let lines = self.item.lines(&self.readings());
        self.cache.get(lines, &self.cfg)
    }

    fn finished(&self, t: Duration) -> bool {
        self.marquee.as_ref().is_some_and(|m| m.finished(t))
    }

    fn duration(&self) -> Option<Duration> {
        self.marquee.as_ref().and_then(|m| m.duration())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fetch::Body;
    use serde_json::json;

    #[test]
    fn text_wraps_the_value_or_puts_it_under() {
        let v = Reading::Value("21".into());
        let item = |text: &str| ApiItem { text: text.into(), ..Default::default() };
        assert_eq!(item("{}").lines(std::slice::from_ref(&v)), ["21"]);
        assert_eq!(item("TEMP {}F").lines(std::slice::from_ref(&v)), ["TEMP 21F"]);
        assert_eq!(item("OUTSIDE|{} F").lines(std::slice::from_ref(&v)), ["OUTSIDE", "21 F"]);
        assert_eq!(item("FOXES FOUND").lines(std::slice::from_ref(&v)), ["FOXES FOUND", "21"]);
        assert_eq!(item("X").lines(&[Reading::Waiting]), ["LOADING"]);
        assert_eq!(item("X").lines(&[Reading::Failed("404".into())]), ["NO DATA"]);
    }

    #[test]
    fn several_values_go_where_the_text_says() {
        let v = |s: &str| Reading::Value(s.into());
        let item = |text: &str| ApiItem { text: text.into(), more: vec![Pick::default()], ..Default::default() };
        assert_eq!(item("KP {1}|FLUX {2}").lines(&[v("3"), v("92")]), ["KP 3", "FLUX 92"]);
        assert_eq!(item("{2} {}").lines(&[v("{2}"), v("b")]), ["b {2}"], "values aren't filled again");
        assert_eq!(item("SUN").lines(&[v("3"), v("92")]), ["SUN", "3", "92"]);
        assert_eq!(item("{} {2} {9} {x").lines(&[v("3"), Reading::Failed("gone".into())]), ["3 - {9} {x"]);
    }

    #[test]
    fn a_scrolling_slide_runs_one_pass_of_long_text() {
        let item = ApiItem { url: "https://a.example/".into(), path: "[*].t".into(), scroll: true, ..Default::default() };
        let f = Arc::new(Fetcher::default());
        f.record(&item.request(), &Ok(Body::Json(json!([{"t": "a headline much longer than forty characters is"}, {"t": "two"}]))));
        let s = Api::new(&item, Some(f), &TextConfig::default());
        let d = s.duration().unwrap();
        assert!(d > Duration::from_secs(10) && s.finished(d) && !s.finished(d / 2), "{d:?}");
        // Items saved before these fields existed still load.
        let old: ApiItem = serde_json::from_str(r#"{"url": "https://a.example/", "path": "a", "text": "{}"}"#).unwrap();
        assert!(!old.scroll && old.more.is_empty());
    }

    #[test]
    fn cleaning_refuses_other_schemes_and_odd_headers() {
        let ok = ApiItem { url: " https://a.example/x ".into(), headers: vec!["X-Key: 1".into(), " ".into()], text: " ".into(), every_seconds: 1, decimals: Some(9), ..Default::default() };
        let c = ok.cleaned().unwrap();
        assert_eq!((c.url.as_str(), c.headers.len(), c.text.as_str(), c.every_seconds, c.decimals), ("https://a.example/x", 1, "{}", 15, Some(6)));
        for url in ["file:///etc/passwd", "ftp://a.example/x", "https://a b.example/"] {
            assert!(ApiItem { url: url.into(), ..Default::default() }.cleaned().is_err(), "{url}");
        }
        assert!(ApiItem { url: "https://a.example/".into(), headers: vec!["no colon".into()], ..Default::default() }.cleaned().is_err());
        assert!(ApiItem { url: "https://a.example/".into(), path: "a[".into(), ..Default::default() }.cleaned().is_err());
    }

    #[test]
    fn titles_hide_the_query_and_draws_the_fetched_value() {
        let item = ApiItem { url: "https://api.example.org/v1/now?key=SECRET".into(), path: "a".into(), text: "A {}".into(), ..Default::default() };
        assert_eq!(item.title(), "api api.example.org: a");
        let f = Arc::new(Fetcher::default());
        f.record(&item.request(), &Ok(Body::Json(json!({"a": 7}))));
        let mut s = Api::new(&item, Some(f), &TextConfig::default());
        assert_eq!(s.item.lines(&s.readings()), ["A 7"]);
        assert!(!s.drawing(Duration::ZERO).paths.is_empty());
    }
}
