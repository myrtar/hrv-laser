//! The API slide: one value from a web API's answer, in a line of text. The fetching is
//! done in the background (`crate::fetch`); this picks the value and draws it, live.

use std::sync::Arc;
use std::time::Duration;

use anyhow::bail;
use serde::{Deserialize, Serialize};

use super::live::BlockCache;
use super::{Source, TextConfig};
use crate::fetch::{redacted, Fetcher, Reading, Request};
use crate::font::FontName;
use crate::geom::Drawing;
use crate::show::{clean_text, TEXT_MAX};

/// Where the value goes in the text.
pub const PLACEHOLDER: &str = "{}";
pub const MAX_HEADERS: usize = 8;
pub const URL_MAX: usize = 2000;
pub const PATH_MAX: usize = 200;
pub const EVERY_RANGE: std::ops::RangeInclusive<u32> = 15..=86_400;

/// An API item's settings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ApiItem {
    /// An http or https URL, answering JSON (or plain text).
    pub url: String,
    /// `Name: value` lines sent with it, e.g. an API key.
    pub headers: Vec<String>,
    /// The value in the answer: `current.temperature_2m`, `data[0].name`, `list[-1].x`;
    /// empty for the whole answer (a plain-text one's first line).
    pub path: String,
    /// The words around it, `{}` standing for the value; | or a new line starts a line.
    /// With no `{}`, the value gets a line of its own under the text.
    pub text: String,
    /// Rounds a number to this many decimals.
    pub decimals: Option<u8>,
    /// How often to fetch it.
    pub every_seconds: u32,
    /// "laser" or "hershey"; unset = `[text] font`.
    pub font: Option<FontName>,
}

impl Default for ApiItem {
    fn default() -> Self {
        Self { url: String::new(), headers: Vec::new(), path: String::new(), text: PLACEHOLDER.into(), decimals: None, every_seconds: 300, font: None }
    }
}

impl ApiItem {
    /// Checked for the show: an http(s) URL, well-formed headers and path, limits applied.
    pub fn cleaned(mut self) -> anyhow::Result<Self> {
        let (url, headers) = clean_request(&self.url, &self.headers)?;
        (self.url, self.headers) = (url, headers);
        self.path = self.path.trim().to_string();
        if self.path.chars().count() > PATH_MAX || self.path.chars().any(char::is_control) {
            bail!("the path is too long, or has control characters");
        }
        crate::fetch::check_path(&self.path).map_err(anyhow::Error::msg)?;
        self.text = if self.text.trim().is_empty() { PLACEHOLDER.into() } else { clean_text(&self.text, TEXT_MAX, true, "text")? };
        self.decimals = self.decimals.map(|d| d.min(6));
        self.every_seconds = self.every_seconds.clamp(*EVERY_RANGE.start(), *EVERY_RANGE.end());
        Ok(self)
    }

    pub fn request(&self) -> Request {
        Request { url: self.url.clone(), headers: self.headers.clone() }
    }

    /// For the playlist: the host and what's picked, no keys.
    pub fn title(&self) -> String {
        let host = redacted(&self.url).split("://").nth(1).unwrap_or(&self.url).split('/').next().unwrap_or("");
        if self.path.is_empty() { format!("api {host}") } else { format!("api {host}: {}", self.path) }
    }

    /// The lines to draw for a reading.
    pub fn lines(&self, reading: &Reading) -> Vec<String> {
        let value = match reading {
            Reading::Value(v) => v.clone(),
            Reading::Waiting => return vec!["LOADING".into()],
            Reading::Failed(_) => return vec!["NO DATA".into()],
        };
        let mut lines: Vec<String> = self.text.split(['\n', '|']).map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect();
        if lines.iter().any(|l| l.contains(PLACEHOLDER)) {
            for l in &mut lines {
                *l = l.replace(PLACEHOLDER, &value);
            }
        } else {
            lines.push(value);
        }
        lines.retain(|l| !l.trim().is_empty());
        if lines.is_empty() {
            lines.push("-".into());
        }
        lines
    }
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
}

impl Api {
    pub fn new(item: &ApiItem, fetcher: Option<Arc<Fetcher>>, cfg: &TextConfig) -> Self {
        Self { item: item.clone(), fetcher, cfg: cfg.clone(), cache: BlockCache::default() }
    }

    fn reading(&self) -> Reading {
        match &self.fetcher {
            Some(f) => f.reading(&self.item.request(), &self.item.path, self.item.decimals),
            None => Reading::Waiting,
        }
    }
}

impl Source for Api {
    fn name(&self) -> String {
        self.item.title()
    }

    fn drawing(&mut self, _t: Duration) -> Drawing {
        let lines = self.item.lines(&self.reading());
        self.cache.get(lines, &self.cfg)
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
        assert_eq!(item("{}").lines(&v), ["21"]);
        assert_eq!(item("TEMP {}F").lines(&v), ["TEMP 21F"]);
        assert_eq!(item("OUTSIDE|{} F").lines(&v), ["OUTSIDE", "21 F"]);
        assert_eq!(item("FOXES FOUND").lines(&v), ["FOXES FOUND", "21"]);
        assert_eq!(item("X").lines(&Reading::Waiting), ["LOADING"]);
        assert_eq!(item("X").lines(&Reading::Failed("404".into())), ["NO DATA"]);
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
        assert_eq!(s.item.lines(&s.reading()), ["A 7"]);
        assert!(!s.drawing(Duration::ZERO).paths.is_empty());
    }
}
