//! Live leaderboards: a board filled from a list in some web API's answer, whatever that
//! API's shape. The panel finds the lists in an answer (`tables`), guesses which column is
//! the team and which the points, and the person picks; what's kept is three paths. The
//! fetching is `crate::fetch`'s, shared with the API slides.

use std::collections::BTreeMap;
use std::time::Duration;

use anyhow::bail;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::fetch::{self, Body, Fetcher, Request};
use crate::show::{strip_unsafe, Board, Entry, ShowStore, ENTRIES_MAX, MAX_SCORE, NAME_MAX};
use crate::source::api::{clean_request, EVERY_RANGE, PATH_MAX};

/// As a column: the row's own key, for answers like `{"TEAM A": {"points": 5}}`.
pub const KEY: &str = "@key";
/// Reasons rows were left out, reported at most this many.
const NOTES_MAX: usize = 5;

/// Where a board's scores come from.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Feed {
    /// Off keeps the settings but stops updating the board.
    pub on: bool,
    pub url: String,
    /// `Name: value` lines, e.g. an API key.
    pub headers: Vec<String>,
    pub every_seconds: u32,
    /// Path of the list (or of an object with one entry a team); empty = the whole answer.
    pub rows: String,
    /// The team's name in a row: a path within it, or `@key`.
    pub name: String,
    /// The points in a row: a path within it; empty = the row itself. A list counts its entries.
    pub score: String,
    /// Points are divided by this, then rounded (seconds to minutes, or scores over 9999).
    pub divide: f64,
    /// Adds up a team's rows (a log of finds) instead of keeping its first.
    pub sum: bool,
}

impl Default for Feed {
    fn default() -> Self {
        Self { on: true, url: String::new(), headers: vec![], every_seconds: 60, rows: String::new(), name: String::new(), score: String::new(), divide: 1.0, sum: false }
    }
}

impl Feed {
    pub fn cleaned(mut self) -> anyhow::Result<Self> {
        (self.url, self.headers) = clean_request(&self.url, &self.headers)?;
        for p in [&mut self.rows, &mut self.name, &mut self.score] {
            *p = p.trim().to_string();
            if p.chars().count() > PATH_MAX || p.chars().any(char::is_control) {
                bail!("a path is too long, or has control characters");
            }
            fetch::check_path(p).map_err(anyhow::Error::msg)?;
            if fetch::has_all(p) {
                bail!("[*] doesn't work in a board's columns");
            }
        }
        if !(self.divide.is_finite() && self.divide > 0.0) {
            bail!("points have to be divided by more than 0");
        }
        self.every_seconds = self.every_seconds.clamp(*EVERY_RANGE.start(), *EVERY_RANGE.end());
        Ok(self)
    }

    pub fn request(&self) -> Request {
        Request { url: self.url.clone(), headers: self.headers.clone() }
    }

    /// The board's entries out of an answer, and why any rows were left out. It fails, so
    /// the board keeps what it has, rather than empty it or show a wrong score.
    pub fn read(&self, body: &Body, ascending: bool) -> Result<(Vec<Entry>, Vec<String>), String> {
        let list = fetch::extract(body, &self.rows)?;
        let rows = rows(&list).ok_or("that isn't a list")?;
        let mut out: Vec<Entry> = Vec::new();
        let mut at: std::collections::HashMap<String, usize> = Default::default();
        let (mut notes, mut left_out) = (Vec::new(), 0);
        let mut skip = |why: String| {
            left_out += 1;
            if notes.len() < NOTES_MAX {
                notes.push(why);
            }
        };
        for (i, (key, row)) in rows.iter().enumerate() {
            let Some(name) = cell(*key, row, &self.name).and_then(|v| team(&v)) else {
                skip(format!("row {}: no team name", i + 1));
                continue;
            };
            let Some(points) = cell(*key, row, &self.score).and_then(|v| number(&v)) else {
                skip(format!("{name}: no points"));
                continue;
            };
            match at.get(&name) {
                Some(&j) if self.sum => out[j].score += points,
                Some(_) => skip(format!("{name}: listed twice, first one kept")),
                None => {
                    at.insert(name.clone(), out.len());
                    out.push(Entry { name, score: points });
                }
            }
        }
        if out.is_empty() {
            return Err(match notes.first() {
                Some(why) => format!("no teams with points in the answer ({why})"),
                None => "the list is empty".into(),
            });
        }
        for e in &mut out {
            // Below nothing reads as nothing: boards show 0 to 9999.
            e.score = (e.score / self.divide).round().max(0.0);
            if e.score > MAX_SCORE {
                return Err(format!("{} has {}; boards go up to {MAX_SCORE}, so divide the points", e.name, e.score));
            }
        }
        if out.len() > ENTRIES_MAX {
            out.sort_by(|a, b| if ascending { a.score.total_cmp(&b.score) } else { b.score.total_cmp(&a.score) });
            notes.insert(0, format!("{} teams; the best {ENTRIES_MAX} kept", out.len()));
            out.truncate(ENTRIES_MAX);
        }
        if left_out > NOTES_MAX {
            notes.push(format!("{left_out} rows left out in all"));
        }
        Ok((out, notes))
    }
}

/// A list's rows, or an object's entries with their keys.
fn rows(v: &Value) -> Option<Vec<(Option<&str>, &Value)>> {
    match v {
        Value::Array(a) => Some(a.iter().map(|x| (None, x)).collect()),
        Value::Object(m) => Some(m.iter().map(|(k, x)| (Some(k.as_str()), x)).collect()),
        _ => None,
    }
}

fn cell(key: Option<&str>, row: &Value, path: &str) -> Option<Value> {
    if path == KEY {
        return key.map(|k| Value::String(k.into()));
    }
    fetch::extract_value(row, path).ok()
}

/// A team's name as boards keep them: capitals, nothing invisible, cut to fit.
fn team(v: &Value) -> Option<String> {
    let s = match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => return None,
    };
    let s: String = strip_unsafe(&s, false).trim().to_uppercase().chars().take(NAME_MAX).collect();
    let s = s.trim().to_string();
    (!s.is_empty()).then_some(s)
}

/// Points: a number, one written as text (`"1,250"`), or a list's length. Null is 0: a team
/// that hasn't scored yet.
fn number(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().replace(',', "").parse().ok().filter(|f: &f64| f.is_finite()),
        Value::Array(a) => Some(a.len() as f64),
        Value::Null => Some(0.0),
        _ => None,
    }
}

/// One column a list's rows have.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Column {
    pub path: String,
    /// The first few rows' values.
    pub samples: Vec<String>,
    /// Usable as points.
    pub numeric: bool,
}

/// A list found in an answer.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Table {
    pub path: String,
    pub count: usize,
    pub columns: Vec<Column>,
    /// The columns that look like the team and the points.
    pub name: Option<String>,
    pub score: Option<String>,
    #[serde(skip)]
    fit: i32,
}

/// Rows looked at to work out the columns.
const SAMPLE_ROWS: usize = 20;
const COLUMNS_MAX: usize = 60;
const TABLES_MAX: usize = 20;
const DEPTH_MAX: usize = 8;

/// The likeliest first; an exact match beats a partial one.
const NAME_WORDS: &[&str] = &["teamname", "team", "displayname", "name", "callsign", "call", "player", "username", "user", "handle", "participant", "title"];
const SCORE_WORDS: &[&str] = &["score", "points", "pts", "totalscore", "totalpoints", "total", "found", "solves", "count", "value"];
/// Of `SCORE_WORDS`, those that only might be: any column with "score" or "points" somewhere
/// in its name comes before these.
const WEAK_WORDS: &[&str] = &["total", "found", "solves", "count", "value"];
/// Numbers that aren't points.
const NOT_SCORE: &[&str] = &["id", "rank", "pos", "position", "place", "number", "index", "time", "timestamp", "date", "year", "updated", "created"];
/// What a name that isn't points ends in: `scoreUpdatedAt`, `pointsRank`.
const NOT_SCORE_ENDS: &[&str] = &["id", "rank", "at", "time", "timestamp", "date"];

/// The lists in an answer that could fill a board, the likeliest first.
pub fn tables(body: &Body) -> Vec<Table> {
    let Body::Json(v) = body else { return vec![] };
    let mut out = Vec::new();
    find(v, "", 0, &mut out);
    out.sort_by_key(|t: &Table| -t.fit);
    out.truncate(TABLES_MAX);
    out
}

fn find(v: &Value, path: &str, depth: usize, out: &mut Vec<Table>) {
    if depth > DEPTH_MAX || out.len() >= TABLES_MAX * 5 {
        return;
    }
    out.extend(table(v, path));
    match v {
        // Lists of alike rows: what's inside the first few stands for the rest.
        Value::Array(a) => a.iter().take(5).enumerate().for_each(|(i, x)| find(x, &format!("{path}[{i}]"), depth + 1, out)),
        Value::Object(m) => m.iter().filter(|(k, _)| !k.contains('"')).take(100).for_each(|(k, x)| find(x, &fetch::join_key(path, k), depth + 1, out)),
        _ => {}
    }
}

fn table(v: &Value, path: &str) -> Option<Table> {
    let rows = rows(v)?;
    let keyed = v.is_object();
    let nested = !rows.is_empty() && rows.iter().all(|(_, r)| r.is_object() || r.is_array());
    let numbers = !rows.is_empty() && rows.iter().all(|(_, r)| r.is_number());
    // An object is a list of teams only if its entries are alike; an ordinary record isn't.
    let alike = !keyed || numbers || (nested && rows.iter().all(|(_, r)| r.is_object()));
    if !(alike && (nested || (keyed && numbers))) {
        return None;
    }
    let sample = &rows[..rows.len().min(SAMPLE_ROWS)];
    let mut paths: Vec<String> = Vec::new();
    if keyed {
        paths.push(KEY.into());
    }
    for (_, row) in sample {
        leaves(row, "", 0, &mut paths);
    }
    let columns: Vec<Column> = paths
        .into_iter()
        .map(|p| {
            let cells: Vec<Value> = sample.iter().filter_map(|(k, r)| cell(*k, r, &p)).filter(|c| !c.is_null()).collect();
            let numeric = p != KEY && !cells.is_empty() && cells.iter().filter(|c| number(c).is_some()).count() * 2 > cells.len();
            let samples = cells.iter().take(3).map(|c| fetch::format_value(c, None)).collect();
            Column { path: p, samples, numeric }
        })
        .collect();
    let (name, by_name) = guess(&columns, NAME_WORDS, |c| !c.numeric);
    // Keys name the teams unless a column plainly does.
    let (name, by_name) = if keyed && by_name < 100 { (Some(KEY.to_string()), 0) } else { (name, by_name) };
    let (score, by_score) = guess(&columns, SCORE_WORDS, |c| {
        let w = word(&c.path);
        c.numeric && !NOT_SCORE.contains(&w.as_str()) && !NOT_SCORE_ENDS.iter().any(|e| w.ends_with(e))
    });
    let fit = by_name + by_score + if name.is_some() && score.is_some() { 50 } else { 0 } + rows.len().min(10) as i32;
    Some(Table { path: path.into(), count: rows.len(), columns, name, score, fit })
}

/// The paths of a row's values; the row itself (an empty path) when it's a plain value.
fn leaves(v: &Value, path: &str, depth: usize, out: &mut Vec<String>) {
    match v {
        Value::Object(m) if depth < 4 => m.iter().filter(|(k, _)| !k.contains('"')).for_each(|(k, x)| leaves(x, &fetch::join_key(path, k), depth + 1, out)),
        // A row that is itself a list has its columns by position.
        Value::Array(a) if depth == 0 => a.iter().take(20).enumerate().for_each(|(i, x)| leaves(x, &format!("[{i}]"), 1, out)),
        Value::Object(_) => {}
        _ if out.len() < COLUMNS_MAX && !out.iter().any(|p| p == path) => out.push(path.into()),
        _ => {}
    }
}

/// The last key of a path, letters only: `stats.Team_Name` is `teamname`.
fn word(path: &str) -> String {
    let last = path.rsplit('.').next().unwrap_or(path);
    last.chars().filter(char::is_ascii_alphabetic).collect::<String>().to_ascii_lowercase()
}

/// The column that best fits `words`, and how well: 100 up exact, 50 up partly, 1 up for a
/// weak word, 0 not at all.
fn guess(columns: &[Column], words: &[&str], ok: impl Fn(&Column) -> bool) -> (Option<String>, i32) {
    let fit = |c: &Column| {
        let w = word(&c.path);
        // Shallow before deep: `name` rather than `captain.name`.
        let deep = c.path.matches('.').count() as i32;
        let at = |f: &dyn Fn(&str) -> bool| words.iter().position(|x| f(x)).map(|i| words.len() as i32 - i as i32);
        match (at(&|x| x == w), at(&|x| w.contains(x))) {
            (Some(n), _) if !WEAK_WORDS.contains(&w.as_str()) => 100 + 2 * n - deep,
            (_, Some(n)) if WEAK_WORDS.iter().any(|x| w.contains(x)) && !SCORE_WORDS[..3].iter().any(|x| w.contains(x)) => (n - deep).max(1),
            (_, Some(n)) => 50 + n - deep,
            _ => 0,
        }
    };
    let mut best: (Option<String>, i32) = (None, -1);
    for c in columns.iter().filter(|c| c.path != KEY && ok(c)) {
        if fit(c) > best.1 {
            best = (Some(c.path.clone()), fit(c));
        }
    }
    (best.0, best.1.max(0))
}

/// How a board's feed is doing, for the panel.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct State {
    pub teams: usize,
    pub notes: Vec<String>,
    pub error: Option<String>,
}

/// The requests live boards make, with how often.
pub fn wanted(boards: &[Board]) -> impl Iterator<Item = (Request, Duration)> + '_ {
    boards.iter().filter_map(|b| b.feed.as_ref()).filter(|f| f.on).map(|f| (f.request(), Duration::from_secs(f.every_seconds.into())))
}

/// Puts the latest answer to `req` on every live board that reads it. A board is saved only
/// when its scores changed, to spare the SD card.
pub fn apply(store: &ShowStore, fetcher: &Fetcher, req: &Request) {
    let Some(body) = fetcher.body(req) else { return };
    let boards: Vec<Board> = store.read().boards.iter().filter(|b| b.feed.as_ref().is_some_and(|f| f.on && f.request() == *req)).cloned().collect();
    for board in boards {
        let Some(feed) = &board.feed else { continue };
        let state = match feed.read(&body, board.ascending) {
            Ok((entries, notes)) => {
                let teams = entries.len();
                let saved = if entries == board.entries {
                    Ok(())
                } else {
                    store.update(|s| {
                        // Unless the feed was changed or removed meanwhile.
                        if let Some(b) = s.boards.iter_mut().find(|b| b.id == board.id && b.feed == board.feed) {
                            b.entries = entries;
                        }
                        Ok(())
                    })
                };
                crate::health::fed();
                State { teams, notes, error: saved.err().map(|e| format!("saving: {e:#}")) }
            }
            Err(why) => {
                eprintln!("board {}: {why}", board.id);
                State { error: Some(why), ..Default::default() }
            }
        };
        fetcher.set_board(&board.id, state);
    }
}

/// Every live board's state by id: what its last answer gave, or why there's none.
pub fn states(store: &ShowStore, fetcher: &Fetcher) -> BTreeMap<String, Value> {
    let show = store.read();
    show.boards
        .iter()
        .filter_map(|b| {
            let feed = b.feed.as_ref().filter(|f| f.on)?;
            let state = fetcher.board(&b.id).unwrap_or_default();
            let (ok_secs, failing) = fetcher.health(&feed.request());
            Some((b.id.clone(), serde_json::json!({ "ok_secs": ok_secs, "error": failing.or(state.error), "teams": state.teams, "notes": state.notes })))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The feed the first guess gives, and the board it makes.
    fn guessed(v: Value) -> (Feed, Vec<(String, f64)>) {
        let body = Body::Json(v);
        let t = tables(&body).into_iter().next().expect("a list");
        let feed = Feed { rows: t.path, name: t.name.unwrap(), score: t.score.unwrap(), ..Default::default() };
        let got = feed.read(&body, false).unwrap().0.into_iter().map(|e| (e.name, e.score)).collect();
        (feed, got)
    }

    fn two() -> Vec<(String, f64)> {
        vec![("RED".into(), 12.0), ("BLUE".into(), 7.0)]
    }

    #[test]
    fn finds_the_scoreboard_in_answers_of_any_shape() {
        // A bare list; CTFd's envelope with decoys; nested; keyed by team; text numbers; rows as lists.
        let shapes = [
            json!([{"name": "Red", "score": 12}, {"name": "Blue", "score": 7}]),
            json!({"success": true, "meta": {"page": 1, "per_page": 50}, "data": [
                {"pos": 1, "account_id": 9, "name": "Red", "score": 12, "members": [{"id": 1, "name": "a", "score": 3}]},
                {"pos": 2, "account_id": 4, "name": "Blue", "score": 7, "members": []}]}),
            json!({"game": {"divisions": [{"title": "Open", "standings": [
                {"rank": 1, "team": {"id": 1, "displayName": "Red"}, "totals": {"points": 12}},
                {"rank": 2, "team": {"id": 2, "displayName": "Blue"}, "totals": {"points": 7}}]}]}}),
            json!({"scores": {"Red": {"points": 12, "rank": 1}, "Blue": {"points": 7, "rank": 2}}}),
            json!({"updated": "now", "scores": {"Red": 12, "Blue": 7}}),
            json!({"rows": [{"Team Name": "Red", "Total Points": "12"}, {"Team Name": "Blue", "Total Points": "7"}]}),
            json!([["Red", 12], ["Blue", 7]]),
            json!({"links": [{"rel": "self", "href": "x"}], "result": {"ladder": [
                {"placement": 1, "crew": {"uid": 5, "Display Name": "Red"}, "tally": {"solves": [], "pointsTotal": 12, "pointsUpdatedAt": 1798160502}},
                {"placement": 2, "crew": {"uid": 6, "Display Name": "Blue"}, "tally": {"solves": [1, 2], "pointsTotal": 7, "pointsUpdatedAt": 1798160503}}]}}),
        ];
        for s in shapes {
            let mut want = two();
            let (feed, mut got) = guessed(s.clone());
            want.sort_by(|a, b| a.0.cmp(&b.0));
            got.sort_by(|a, b| a.0.cmp(&b.0));
            assert_eq!(got, want, "{s} read as {feed:?}");
        }
    }

    #[test]
    fn odd_rows_are_left_out_and_said_so() {
        let f = Feed { name: "n".into(), score: "p".into(), ..Default::default() };
        let read = |v| f.read(&Body::Json(v), false);
        let (e, notes) = read(json!([{"n": " a\u{202E}b "  , "p": "1,250"}, {"n": "", "p": 1}, {"n": "c"}, {"n": "d", "p": null}, {"n": "AB", "p": 9}, {"n": "e", "p": -4}])).unwrap();
        assert_eq!(e.iter().map(|e| (e.name.as_str(), e.score)).collect::<Vec<_>>(), [("AB", 1250.0), ("D", 0.0), ("E", 0.0)]);
        assert_eq!(notes, ["row 2: no team name", "C: no points", "AB: listed twice, first one kept"]);
        let long = read(json!([{"n": "x".repeat(90), "p": 1}])).unwrap().0;
        assert_eq!(long[0].name.len(), NAME_MAX);
    }

    #[test]
    fn a_useless_answer_is_an_error_not_an_empty_board() {
        let f = Feed { rows: "teams".into(), name: "n".into(), score: "p".into(), ..Default::default() };
        for v in [json!({"teams": []}), json!({"error": "maintenance"}), json!({"teams": "soon"}), json!({"teams": [{"x": 1}]})] {
            assert!(f.read(&Body::Json(v.clone()), false).is_err(), "{v}");
        }
        assert!(f.read(&Body::Text("<html>".into()), false).is_err());
    }

    #[test]
    fn points_divide_add_up_and_are_never_clipped() {
        let big = Body::Json(json!([{"n": "a", "p": 12000}, {"n": "a", "p": 600}]));
        let f = Feed { name: "n".into(), score: "p".into(), ..Default::default() };
        assert!(f.read(&big, false).unwrap_err().contains("divide"));
        let f = Feed { divide: 60.0, sum: true, ..f };
        assert_eq!(f.read(&big, false).unwrap().0[0].score, 210.0);
        // A list as points counts its entries.
        let solves = Body::Json(json!([{"n": "a", "p": ["x", "y"]}]));
        assert_eq!(Feed { divide: 1.0, ..f }.read(&solves, false).unwrap().0[0].score, 2.0);
    }

    #[test]
    fn answers_fill_the_board_and_failures_leave_it() {
        let dir = std::env::temp_dir().join(format!("hrv-feed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = ShowStore::open(&dir).unwrap();
        let feed = Feed { url: "https://example.org/s".into(), name: "n".into(), score: "p".into(), ..Default::default() };
        let id = store.read().boards[0].id.clone();
        store.update(|s| { s.boards[0].feed = Some(feed.clone()); Ok(()) }).unwrap();
        assert!(fetch::wanted(&store).iter().any(|(r, _)| *r == feed.request()));
        let f = Fetcher::default();
        let send = |got: Result<Body, String>| { f.record(&feed.request(), &got); apply(&store, &f, &feed.request()); };
        send(Ok(Body::Json(json!([{"n": "a", "p": 3}]))));
        let entries = || store.read().boards[0].entries.clone();
        assert_eq!(entries(), [Entry { name: "A".into(), score: 3.0 }]);
        let rev = store.revision();
        send(Ok(Body::Json(json!([{"n": "a", "p": 3}]))));
        assert_eq!(store.revision(), rev, "unchanged scores aren't saved again");
        send(Ok(Body::Json(json!([]))));
        assert_eq!(entries().len(), 1);
        assert!(states(&store, &f)[&id]["error"].as_str().unwrap().contains("empty"));
        send(Err("timed out".into()));
        assert_eq!(entries().len(), 1);
        assert_eq!(states(&store, &f)[&id]["error"], "timed out");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cleaning_checks_the_request_paths_and_divisor() {
        let ok = Feed { url: "https://a.example/".into(), every_seconds: 1, ..Default::default() };
        assert_eq!(ok.clone().cleaned().unwrap().every_seconds, 15);
        for bad in [Feed { url: "file:///etc/passwd".into(), ..ok.clone() }, Feed { divide: 0.0, ..ok.clone() }, Feed { rows: "a[".into(), ..ok.clone() }, Feed { name: "a[*]".into(), ..ok }] {
            assert!(bad.clone().cleaned().is_err(), "{bad:?}");
        }
    }
}
