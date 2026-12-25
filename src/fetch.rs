//! Web API data for API items: a background thread that fetches each request the show's
//! enabled API items make, every so often, and keeps the latest answer. The slide picks its
//! value out of that answer when it draws, so it's ready the moment the item comes up.
//!
//! Requests go through `curl` (on Raspberry Pi OS already): HTTPS without TLS crates in the
//! Pi's native build. The URL and headers reach curl on stdin, not its command line, so API
//! keys don't show in `ps`; only http and https are allowed, redirects included.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::Value;

use crate::show::ShowStore;
use crate::source::Content;

/// Answers bigger than this are refused: a value for the wall, not a download.
pub const MAX_BODY: usize = 256 * 1024;
/// How long one request may take, connecting included.
const TIMEOUT_SECS: u32 = 10;
/// A failing request is tried again this soon at most, whatever its interval.
const RETRY: Duration = Duration::from_secs(60);
/// An answer nothing wants any more (an editor's test fetch) is kept this long.
const KEEP_UNWANTED: Duration = Duration::from_secs(600);

/// One request: what's fetched. Items asking the same thing share one fetch.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Request {
    pub url: String,
    /// `Name: value` lines.
    pub headers: Vec<String>,
}

/// An answer: JSON when it parses as JSON, otherwise the text.
#[derive(Clone, Debug, PartialEq)]
pub enum Body {
    Json(Value),
    Text(String),
}

/// What an item has to show.
#[derive(Clone, Debug, PartialEq)]
pub enum Reading {
    /// Not fetched yet.
    Waiting,
    /// Never fetched successfully; why.
    Failed(String),
    /// The value, from the latest good answer (which may be older than a failure since).
    Value(String),
}

#[derive(Default)]
struct Entry {
    body: Option<Arc<Body>>,
    ok_at: Option<Instant>,
    error: Option<String>,
    tried_at: Option<Instant>,
    every: Option<Duration>,
}

/// The answers, shared between the fetch thread, the slides and the panel.
#[derive(Default)]
pub struct Fetcher {
    entries: Mutex<HashMap<Request, Entry>>,
    /// How each live board's last answer went, by board id (`crate::feed`).
    boards: Mutex<HashMap<String, crate::feed::State>>,
}

/// One request's state, for the panel.
#[derive(Clone, Debug, Serialize)]
pub struct Row {
    pub url: String,
    /// Seconds since the last good answer.
    pub ok_secs: Option<u64>,
    pub error: Option<String>,
    pub every: Option<u64>,
}

impl Fetcher {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<Request, Entry>> {
        self.entries.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The latest good answer to `req`.
    pub fn body(&self, req: &Request) -> Option<Arc<Body>> {
        self.lock().get(req).and_then(|e| e.body.clone())
    }

    /// Seconds since the last good answer to `req`, and the error since, if any.
    pub fn health(&self, req: &Request) -> (Option<u64>, Option<String>) {
        self.lock().get(req).map_or((None, None), |e| (e.ok_at.map(|t| t.elapsed().as_secs()), e.error.clone()))
    }

    pub fn set_board(&self, id: &str, state: crate::feed::State) {
        self.boards.lock().unwrap_or_else(|e| e.into_inner()).insert(id.into(), state);
    }

    pub fn board(&self, id: &str) -> Option<crate::feed::State> {
        self.boards.lock().unwrap_or_else(|e| e.into_inner()).get(id).cloned()
    }

    /// An item's value: `path` picked from the latest answer to `req`, formatted, at most
    /// `max` characters.
    pub fn reading(&self, req: &Request, path: &str, decimals: Option<u8>, max: usize) -> Reading {
        let entries = self.lock();
        let Some(e) = entries.get(req) else { return Reading::Waiting };
        match (&e.body, &e.error) {
            (Some(b), _) => match pick(b, path, decimals, max) {
                Ok(v) => Reading::Value(v),
                Err(why) => Reading::Failed(why),
            },
            (None, Some(err)) => Reading::Failed(err.clone()),
            (None, None) => Reading::Waiting,
        }
    }

    /// Records an answer (or a failure) for `req`.
    pub fn record(&self, req: &Request, got: &Result<Body, String>) {
        let mut entries = self.lock();
        let e = entries.entry(req.clone()).or_default();
        let now = Instant::now();
        e.tried_at = Some(now);
        match got {
            Ok(b) => {
                e.body = Some(Arc::new(b.clone()));
                e.ok_at = Some(now);
                e.error = None;
            }
            Err(why) => e.error = Some(why.clone()),
        }
    }

    /// The requests the show wants now, with how often; the rest stop being fetched.
    fn want(&self, wants: &[(Request, Duration)]) {
        let mut entries = self.lock();
        for e in entries.values_mut() {
            e.every = None;
        }
        for (req, every) in wants {
            entries.entry(req.clone()).or_default().every = Some(*every);
        }
        entries.retain(|_, e| e.every.is_some() || e.tried_at.is_some_and(|t| t.elapsed() < KEEP_UNWANTED));
    }

    /// The wanted requests that are due, oldest first.
    fn due(&self) -> Vec<Request> {
        let entries = self.lock();
        let mut due: Vec<(Option<Instant>, Request)> = entries
            .iter()
            .filter_map(|(req, e)| {
                let every = e.every?;
                let wait = if e.error.is_some() { every.min(RETRY) } else { every };
                e.tried_at.is_none_or(|t| t.elapsed() >= wait).then(|| (e.tried_at, req.clone()))
            })
            .collect();
        due.sort_by_key(|(t, _)| *t);
        due.into_iter().map(|(_, r)| r).collect()
    }

    /// Every wanted request's state, for the panel.
    pub fn rows(&self) -> Vec<Row> {
        let entries = self.lock();
        let mut rows: Vec<Row> = entries
            .iter()
            .filter(|(_, e)| e.every.is_some())
            .map(|(req, e)| Row {
                url: req.url.clone(),
                ok_secs: e.ok_at.map(|t| t.elapsed().as_secs()),
                error: e.error.clone(),
                every: e.every.map(|d| d.as_secs()),
            })
            .collect();
        rows.sort_by(|a, b| a.url.cmp(&b.url));
        rows
    }
}

static FETCHER: OnceLock<Arc<Fetcher>> = OnceLock::new();

/// The process's fetcher, once started.
pub fn get() -> Option<Arc<Fetcher>> {
    FETCHER.get().cloned()
}

/// The requests the show's enabled API items (main playlist and groups) and live boards make,
/// each with the shortest interval any of them asks for.
pub fn wanted(store: &ShowStore) -> Vec<(Request, Duration)> {
    let show = store.read();
    let items = show.items.iter().chain(show.groups.iter().flat_map(|g| g.items.iter()));
    let slides = items.filter(|i| i.enabled).filter_map(|i| match &i.content {
        Content::Api(a) => Some((a.request(), Duration::from_secs(a.every_seconds.into()))),
        _ => None,
    });
    let mut out: Vec<(Request, Duration)> = Vec::new();
    for (req, every) in slides.chain(crate::feed::wanted(&show.boards)) {
        match out.iter_mut().find(|(r, _)| *r == req) {
            Some((_, e)) => *e = (*e).min(every),
            None => out.push((req, every)),
        }
    }
    out
}

/// Starts the fetch thread (once per process).
pub fn start(store: Arc<ShowStore>) -> Arc<Fetcher> {
    let fetcher = FETCHER.get_or_init(Arc::default).clone();
    let f = fetcher.clone();
    let _ = std::thread::Builder::new().name("fetch".into()).spawn(move || {
        let mut revision = None;
        loop {
            if revision != Some(store.revision()) {
                revision = Some(store.revision());
                f.want(&wanted(&store));
            }
            for req in f.due() {
                let got = fetch(&req);
                if let Err(why) = &got {
                    eprintln!("fetch {}: {why}", redacted(&req.url));
                }
                f.record(&req, &got);
                if got.is_ok() {
                    crate::feed::apply(&store, &f, &req);
                }
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    });
    fetcher
}

/// A URL for the log: no query string, which is where API keys usually ride.
pub fn redacted(url: &str) -> &str {
    url.split(['?', '#']).next().unwrap_or(url)
}

/// A string as a curl config value: in double quotes, `\` and `"` escaped.
fn quoted(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Fetches `req` now (blocking, up to the timeout).
pub fn fetch(req: &Request) -> Result<Body, String> {
    let mut config = format!("url = {}\n", quoted(&req.url));
    if !req.headers.iter().any(|h| h.to_ascii_lowercase().starts_with("accept:")) {
        config.push_str("header = \"Accept: application/json, text/plain;q=0.9, */*;q=0.5\"\n");
    }
    for h in &req.headers {
        config.push_str(&format!("header = {}\n", quoted(h)));
    }
    let mut child = Command::new("curl")
        .args(["--silent", "--show-error", "--location", "--fail", "--max-redirs", "5"])
        .args(["--proto", "=http,https", "--proto-redir", "=http,https"])
        .args(["--max-time", &TIMEOUT_SECS.to_string(), "--max-filesize", &MAX_BODY.to_string()])
        .args(["--user-agent", concat!("hrv-laser/", env!("CARGO_PKG_VERSION"))])
        .args(["--config", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { "curl not installed (sudo apt install curl)".into() } else { format!("can't run curl: {e}") })?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(config.as_bytes());
    }
    let mut body = Vec::new();
    let read = child.stdout.take().map(|o| o.take(MAX_BODY as u64 + 1).read_to_end(&mut body));
    if body.len() > MAX_BODY {
        let _ = child.kill();
        let _ = child.wait();
        return Err(format!("answer is over {} KB", MAX_BODY / 1024));
    }
    let mut err = String::new();
    if let Some(mut e) = child.stderr.take() {
        let _ = e.read_to_string(&mut err);
    }
    let status = child.wait().map_err(|e| format!("curl: {e}"))?;
    if !status.success() {
        return Err(curl_error(&err).unwrap_or_else(|| format!("curl failed ({status})")));
    }
    if let Some(Err(e)) = read {
        return Err(format!("reading the answer: {e}"));
    }
    Ok(parse(&body))
}

/// curl's own message, without its `curl: (22) ` prefix.
fn curl_error(stderr: &str) -> Option<String> {
    let line = stderr.lines().map(str::trim).rfind(|l| !l.is_empty())?;
    let line = line.strip_prefix("curl: ").unwrap_or(line);
    let line = match line.strip_prefix('(').and_then(|r| r.split_once(") ")) {
        Some((code, rest)) if code.chars().all(|c| c.is_ascii_digit()) => rest,
        _ => line,
    };
    Some(line.chars().take(160).collect())
}

/// JSON if it is JSON, otherwise text.
pub fn parse(bytes: &[u8]) -> Body {
    match serde_json::from_slice::<Value>(bytes) {
        Ok(v) => Body::Json(v),
        Err(_) => Body::Text(String::from_utf8_lossy(bytes).into_owned()),
    }
}

/// One step of a path: a key, or an index (negative counts from the end).
#[derive(Debug, PartialEq)]
enum Step {
    Key(String),
    Index(i64),
    /// `[*]`: every entry of a list.
    All,
}

/// `current.temperature_2m`, `data[0].name`, `list[-1].main.temp`, `["odd.key"]`.
/// `[*]` is every entry, for a slide that lists them (`pick`). A leading `$` is allowed; an
/// empty path is the whole answer.
fn steps(path: &str) -> Result<Vec<Step>, String> {
    let bad = || format!("can't read the path {path:?}");
    let mut out = Vec::new();
    let mut rest = path.trim().strip_prefix('$').unwrap_or(path.trim());
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix('.') {
            rest = r;
            continue;
        }
        if let Some(r) = rest.strip_prefix('[') {
            let r = r.trim_start();
            if let Some(q) = r.strip_prefix('"') {
                let end = q.find('"').ok_or_else(bad)?;
                out.push(Step::Key(q[..end].to_string()));
                rest = q[end + 1..].trim_start().strip_prefix(']').ok_or_else(bad)?;
            } else {
                let end = r.find(']').ok_or_else(bad)?;
                out.push(match r[..end].trim() {
                    "*" => Step::All,
                    i => Step::Index(i.parse().map_err(|_| bad())?),
                });
                rest = &r[end + 1..];
            }
            continue;
        }
        let end = rest.find(['.', '[']).unwrap_or(rest.len());
        out.push(Step::Key(rest[..end].to_string()));
        rest = &rest[end..];
    }
    Ok(out)
}

/// Whether a path reads.
pub fn check_path(path: &str) -> Result<(), String> {
    steps(path).map(|_| ())
}

/// Whether a path takes every entry of a list.
pub fn has_all(path: &str) -> bool {
    steps(path).is_ok_and(|s| s.contains(&Step::All))
}

/// `base` with a step to `key`: `.key`, or `["key"]` when it isn't a plain name. The panel's
/// `pathKey` writes them the same way.
pub fn join_key(base: &str, key: &str) -> String {
    let plain = key.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    match (plain, base.is_empty()) {
        (true, true) => key.into(),
        (true, false) => format!("{base}.{key}"),
        _ => format!("{base}[\"{key}\"]"),
    }
}

/// Entries `[*]` takes at most.
const ALL_MAX: usize = 20;
/// What goes between them.
const BETWEEN: &str = "  -  ";

/// A path's value as it goes on the wall, at most `max` characters. With `[*]`, every
/// entry's, one after another; entries without it are left out.
pub fn pick(body: &Body, path: &str, decimals: Option<u8>, max: usize) -> Result<String, String> {
    let cut = |s: String| s.chars().take(max).collect::<String>();
    let steps = steps(path)?;
    let (Some(at), Body::Json(json)) = (steps.iter().position(|s| *s == Step::All), body) else {
        return Ok(cut(format_long(&extract(body, path)?, decimals)));
    };
    let rest = &steps[at + 1..];
    if rest.contains(&Step::All) {
        return Err("only one [*] in a path".into());
    }
    let entries: Vec<&Value> = match walk(json, &steps[..at])? {
        Value::Array(a) => a.iter().collect(),
        Value::Object(m) => m.values().collect(),
        _ => return Err("no list there for [*]".into()),
    };
    let found: Vec<String> = entries.iter().filter_map(|v| walk(v, rest).ok()).take(ALL_MAX).map(|v| format_long(v, decimals)).filter(|s| !s.is_empty()).collect();
    if found.is_empty() {
        return Err("nothing in the list has that".into());
    }
    Ok(cut(found.join(BETWEEN)))
}

/// The part of an answer a path names.
pub fn extract(body: &Body, path: &str) -> Result<Value, String> {
    let json = match body {
        Body::Json(v) => v,
        Body::Text(t) if path.trim().is_empty() || path.trim() == "$" => {
            return Ok(Value::String(t.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("").to_string()));
        }
        Body::Text(_) => return Err("the answer isn't JSON".into()),
    };
    extract_value(json, path)
}

/// The part of a JSON value a path names.
pub fn extract_value(json: &Value, path: &str) -> Result<Value, String> {
    walk(json, &steps(path)?).cloned()
}

fn walk<'a>(json: &'a Value, steps: &[Step]) -> Result<&'a Value, String> {
    let mut at = json;
    for step in steps {
        at = match (step, at) {
            (Step::Key(k), Value::Object(m)) => m.get(k).ok_or_else(|| format!("no {k:?} there"))?,
            // A number in a dotted path (`data.0.name`) works as an index too.
            (Step::Key(k), Value::Array(a)) if k.parse::<i64>().is_ok() => index(a, k.parse().unwrap_or(0))?,
            (Step::Index(i), Value::Array(a)) => index(a, *i)?,
            (Step::Key(k), _) => return Err(format!("no {k:?} there")),
            (Step::Index(i), _) => return Err(format!("no list to take [{i}] from")),
            (Step::All, _) => return Err("[*] doesn't work there".into()),
        };
    }
    Ok(at)
}

fn index(a: &[Value], i: i64) -> Result<&Value, String> {
    let n = a.len() as i64;
    let at = if i < 0 { n + i } else { i };
    if (0..n).contains(&at) { Ok(&a[at as usize]) } else { Err(format!("the list has {n}, no [{i}]")) }
}

/// Longest value drawn standing still: past this it wouldn't be readable anyway.
pub const VALUE_MAX: usize = 40;

/// A value as it goes on the wall: a list reads as how many it holds.
pub fn format_value(v: &Value, decimals: Option<u8>) -> String {
    format_long(v, decimals).chars().take(VALUE_MAX).collect()
}

fn format_long(v: &Value, decimals: Option<u8>) -> String {
    match v {
        Value::String(s) => match (decimals, s.trim().parse::<f64>()) {
            // Plenty of APIs send numbers as text.
            (Some(d), Ok(f)) if f.is_finite() => format!("{f:.*}", usize::from(d)),
            _ => crate::show::strip_unsafe(&s.replace(['\n', '\t'], " "), false).trim().to_string(),
        },
        Value::Number(n) => match (decimals, n.as_f64()) {
            (Some(d), Some(f)) => format!("{f:.*}", usize::from(d)),
            _ => n.to_string(),
        },
        Value::Bool(b) => (if *b { "YES" } else { "NO" }).into(),
        Value::Null => "-".into(),
        Value::Array(a) => a.len().to_string(),
        Value::Object(_) => "?".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn body() -> Body {
        Body::Json(json!({
            "current": {"temperature_2m": 21.37, "is_day": true},
            "data": [{"name": "W2FOX"}, {"name": "K2XYZ"}],
            "odd.key": "dotted",
            "none": null,
        }))
    }

    #[test]
    fn paths_pick_keys_indexes_and_quoted_keys() {
        let b = body();
        assert_eq!(extract(&b, "current.temperature_2m").unwrap(), json!(21.37));
        assert_eq!(extract(&b, "$.data[0].name").unwrap(), json!("W2FOX"));
        assert_eq!(extract(&b, "data[-1].name").unwrap(), json!("K2XYZ"));
        assert_eq!(extract(&b, "data.1.name").unwrap(), json!("K2XYZ"));
        assert_eq!(extract(&b, "[\"odd.key\"]").unwrap(), json!("dotted"));
        assert!(extract(&b, "data[2]").unwrap_err().contains("has 2"));
        assert!(extract(&b, "current.wind").unwrap_err().contains("wind"));
        assert!(extract(&b, "data[x").is_err());
    }

    #[test]
    fn a_star_takes_every_entry() {
        let b = body();
        assert_eq!(pick(&b, "data[*].name", None, 300).unwrap(), "W2FOX  -  K2XYZ");
        assert_eq!(pick(&b, "data[*].name", None, 7).unwrap(), "W2FOX  ");
        assert_eq!(pick(&b, "current[*]", Some(0), 300).unwrap(), "YES  -  21");
        assert!(pick(&b, "data[*].wind", None, 300).is_err());
        assert!(pick(&b, "none[*]", None, 300).is_err());
        assert!(pick(&b, "a[*].b[*]", None, 300).is_err());
        assert!(extract(&b, "data[*].name").is_err());
        assert_eq!(join_key("a", "b"), "a.b");
        assert_eq!(join_key("a", "b c"), "a[\"b c\"]");
    }

    #[test]
    fn values_format_for_the_wall() {
        let b = body();
        let f = |p: &str, d| format_value(&extract(&b, p).unwrap(), d);
        assert_eq!(f("current.temperature_2m", None), "21.37");
        assert_eq!(f("current.temperature_2m", Some(0)), "21");
        assert_eq!(f("current.temperature_2m", Some(1)), "21.4");
        assert_eq!(f("current.is_day", None), "YES");
        assert_eq!(f("data", None), "2");
        assert_eq!(f("none", None), "-");
    }

    #[test]
    fn text_answers_give_their_first_line() {
        let b = parse(b"\n  42 foxes  \nmore");
        assert_eq!(b, Body::Text("\n  42 foxes  \nmore".into()));
        assert_eq!(extract(&b, "").unwrap(), json!("42 foxes"));
        assert!(extract(&b, "a.b").is_err());
    }

    #[test]
    fn readings_keep_the_last_good_answer_through_a_failure() {
        let f = Fetcher::default();
        let req = Request { url: "https://example.org/x".into(), headers: vec![] };
        assert_eq!(f.reading(&req, "a", None, VALUE_MAX), Reading::Waiting);
        f.record(&req, &Err("timed out".into()));
        assert_eq!(f.reading(&req, "a", None, VALUE_MAX), Reading::Failed("timed out".into()));
        f.record(&req, &Ok(Body::Json(json!({"a": 5}))));
        f.record(&req, &Err("timed out".into()));
        assert_eq!(f.reading(&req, "a", None, VALUE_MAX), Reading::Value("5".into()));
    }

    #[test]
    fn due_follows_the_interval_and_retries_failures_sooner() {
        let f = Fetcher::default();
        let req = Request { url: "https://example.org/x".into(), headers: vec![] };
        f.want(&[(req.clone(), Duration::from_secs(300))]);
        assert_eq!(f.due(), std::slice::from_ref(&req));
        f.record(&req, &Ok(Body::Text("1".into())));
        assert!(f.due().is_empty());
        // Unwanted: kept a while for the editor, but not fetched.
        f.want(&[]);
        assert!(f.due().is_empty());
        assert_eq!(f.reading(&req, "", None, VALUE_MAX), Reading::Value("1".into()));
        assert!(f.rows().is_empty());
    }

    #[test]
    fn curl_messages_lose_their_prefix_and_urls_their_query() {
        assert_eq!(curl_error("curl: (22) The requested URL returned error: 404\n").unwrap(), "The requested URL returned error: 404");
        assert_eq!(curl_error("curl: (6) Could not resolve host: nowhere").unwrap(), "Could not resolve host: nowhere");
        assert_eq!(redacted("https://a.b/c?key=SECRET"), "https://a.b/c");
        assert_eq!(quoted(r#"X: "a\b""#), r#""X: \"a\\b\"""#);
    }
}
