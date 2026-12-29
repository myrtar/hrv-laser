//! Backups: the whole show (and its media) as one file to download or keep on the laser as a
//! named snapshot, and restoring all or part of one. Everything restored goes through the
//! same checks as live edits, and every restore first snapshots the show it replaces.

use std::path::PathBuf;

use anyhow::{anyhow, bail, Context};
use axum::extract::{Path, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::Utc;
use serde::{Deserialize, Serialize};

use super::{check_content, check_ilda, check_svg, clean_content, clean_name, clean_unit, ApiResult, App};
use crate::beacon::Beacon;
use crate::control::{CalOp, Command};
use crate::show::{check_score, slug, unique_id, Bundle, Parts, Show, BUNDLE_FORMAT, ENTRIES_MAX};
use crate::signals::clean_names;

/// Snapshot files, by name (letters, digits, dashes) without the .json.
fn snapshot_path(app: &App, name: &str) -> anyhow::Result<PathBuf> {
    if name.is_empty() || slug(name) != name {
        bail!("bad snapshot name {name:?}");
    }
    Ok(app.store.snapshots_dir()?.join(format!("{name}.json")))
}

fn attachment(file: &str, bundle: &Bundle) -> ApiResult<Response> {
    let json = serde_json::to_string_pretty(bundle)?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/json".to_string()),
            (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{file}.json\"")),
        ],
        json,
    )
        .into_response())
}

fn stamp() -> String {
    Utc::now().format("%Y%m%d-%H%M%S").to_string()
}

pub async fn download(State(app): State<App>) -> ApiResult<Response> {
    attachment(&format!("hrv-show-{}", stamp()), &app.store.bundle(crate::BUILD)?)
}

#[derive(Serialize)]
pub struct Snapshot {
    name: String,
    /// When it was saved (UTC), from the file.
    saved: String,
    bytes: u64,
}

pub async fn list(State(app): State<App>) -> ApiResult<Json<Vec<Snapshot>>> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(app.store.snapshots_dir()?)? {
        let entry = entry?;
        let Some(name) = entry.file_name().to_str().and_then(|n| n.strip_suffix(".json")).map(str::to_string) else { continue };
        let saved = std::fs::read_to_string(entry.path())
            .ok()
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
            .and_then(|v| v.get("saved").and_then(|s| s.as_str()).map(str::to_string))
            .unwrap_or_default();
        out.push(Snapshot { name, saved, bytes: entry.metadata()?.len() });
    }
    out.sort_by(|a, b| b.saved.cmp(&a.saved));
    Ok(Json(out))
}

/// Saves the current show as a snapshot; returns its name.
fn snapshot(app: &App, name: &str) -> anyhow::Result<String> {
    let dir = app.store.snapshots_dir()?;
    let taken: Vec<String> = std::fs::read_dir(&dir)?
        .filter_map(|e| e.ok()?.file_name().to_str()?.strip_suffix(".json").map(str::to_string))
        .collect();
    let name = unique_id(name, taken.iter().map(String::as_str));
    let json = serde_json::to_string_pretty(&app.store.bundle(crate::BUILD)?)?;
    std::fs::write(dir.join(format!("{name}.json")), json)?;
    Ok(name)
}

#[derive(Deserialize)]
pub struct SaveBody {
    name: String,
}

pub async fn save(State(app): State<App>, Json(b): Json<SaveBody>) -> ApiResult<Json<String>> {
    let name = clean_name(&b.name, "snapshot name")?;
    Ok(Json(snapshot(&app, &name)?))
}

pub async fn download_snapshot(State(app): State<App>, Path(name): Path<String>) -> ApiResult<Response> {
    let text = std::fs::read_to_string(snapshot_path(&app, &name)?).with_context(|| format!("no snapshot {name:?}"))?;
    let bundle: Bundle = serde_json::from_str(&text).context("snapshot is damaged")?;
    attachment(&name, &bundle)
}

pub async fn delete_snapshot(State(app): State<App>, Path(name): Path<String>) -> ApiResult<StatusCode> {
    std::fs::remove_file(snapshot_path(&app, &name)?).with_context(|| format!("no snapshot {name:?}"))?;
    Ok(StatusCode::NO_CONTENT)
}

/// The same checks live edits get, so a file from anywhere can't bring in what the UI
/// would refuse.
fn check_bundle(app: &App, b: &mut Bundle) -> anyhow::Result<()> {
    if b.format != BUNDLE_FORMAT {
        bail!("not an HRV Laser show backup");
    }
    for (name, value) in &b.media {
        if !crate::show::is_media_name(name) {
            bail!("media file {name:?} isn't an SVG or ILDA file");
        }
        app.store.media_path(name)?;
        let bytes = crate::show::media_from_bundle(name, value)?;
        if name.to_lowercase().ends_with(".ild") { check_ilda(name, &bytes)? } else { check_svg(app, name, &bytes)? }
    }
    let show: &mut Show = &mut b.show;
    ids(show.events.iter().map(|e| e.id.as_str()), "event")?;
    ids(show.groups.iter().map(|g| g.id.as_str()), "group")?;
    ids(show.boards.iter().map(|b| b.id.as_str()), "board")?;
    ids(show.items.iter().map(|i| i.id.as_str()), "playlist item")?;
    for e in &mut show.events {
        e.name = clean_name(&e.name, "event name")?;
        if e.end <= e.start {
            bail!("event {} ends before it starts", e.name);
        }
        e.beacon = e.beacon.take().map(Beacon::cleaned).transpose().with_context(|| format!("event {}", e.name))?;
    }
    for g in &mut show.groups {
        g.name = clean_name(&g.name, "group name")?;
        ids(g.items.iter().map(|i| i.id.as_str()), "item in a group")?;
    }
    for board in &mut show.boards {
        board.title = clean_name(&board.title, "board title")?;
        board.unit = clean_unit(&board.unit)?;
        board.feed = board.feed.take().map(crate::feed::Feed::cleaned).transpose().with_context(|| format!("live feed of board {}", board.title))?;
        if board.entries.len() > ENTRIES_MAX {
            bail!("board {} has more than {ENTRIES_MAX} teams", board.title);
        }
        let mut seen = std::collections::HashSet::new();
        for e in &mut board.entries {
            e.name = clean_name(&e.name, "team name")?;
            check_score(e.score).with_context(|| format!("team {:?}", e.name))?;
            if !seen.insert(e.name.clone()) {
                bail!("team {:?} is listed twice on board {}", e.name, board.title);
            }
        }
    }
    // Signals are checked against this laser's scan rate; any on a channel that carries the
    // laser here are left off when they're played (`Signals::compile`), beacons likewise.
    show.settings.signals.check(app.cfg.output.pps).context("signal channels")?;
    show.settings.signal_names = clean_names(std::mem::take(&mut show.settings.signal_names))?;
    let snapshot = show.clone();
    let groups = show.groups.iter_mut().flat_map(|g| g.items.iter_mut().map(|i| (i, true)));
    let items: Vec<_> = show.items.iter_mut().map(|i| (i, false)).chain(groups).collect();
    for (item, in_group) in items {
        clean_content(&mut item.content)?;
        // Media must be in the bundle or already on the laser.
        if let Some(file) = item.content.media_file() {
            if !b.media.contains_key(file) && !app.store.media_path(file)?.exists() {
                bail!("item {} needs {file}, which isn't in the backup", item.id);
            }
            continue;
        }
        check_content(app, &item.content, &snapshot, in_group).with_context(|| format!("item {}", item.id))?;
    }
    Ok(())
}

/// Ids as the panel makes them: letters, digits and dashes, each used once.
fn ids<'a>(list: impl Iterator<Item = &'a str>, what: &str) -> anyhow::Result<()> {
    let mut seen = std::collections::HashSet::new();
    for id in list {
        if id.is_empty() || slug(id) != id {
            bail!("{what} id {id:?} isn't letters, digits and dashes");
        }
        if !seen.insert(id) {
            bail!("two of the {what}s are called {id:?}");
        }
    }
    Ok(())
}

fn restore(app: &App, mut bundle: Bundle, parts: Parts) -> ApiResult<Json<String>> {
    check_bundle(app, &mut bundle)?;
    // So a restore can always be undone.
    let safety = snapshot(app, &format!("before-restore-{}", stamp()))?;
    app.store.restore(bundle, parts)?;
    if parts.settings {
        // Put the restored calibration on the laser now, not at the next start.
        app.commands.send(Command::Calibration(CalOp::Revert)).map_err(|_| anyhow!("engine stopped"))?;
    }
    Ok(Json(safety))
}

#[derive(Deserialize)]
pub struct RestoreUpload {
    bundle: Bundle,
    #[serde(default)]
    parts: Parts,
}

/// Restores from a backup file the browser read; returns the safety snapshot's name.
pub async fn restore_upload(State(app): State<App>, Json(b): Json<RestoreUpload>) -> ApiResult<Json<String>> {
    restore(&app, b.bundle, b.parts)
}

pub async fn restore_snapshot(State(app): State<App>, Path(name): Path<String>, body: Option<Json<Parts>>) -> ApiResult<Json<String>> {
    let text = std::fs::read_to_string(snapshot_path(&app, &name)?).with_context(|| format!("no snapshot {name:?}"))?;
    let bundle: Bundle = serde_json::from_str(&text).context("snapshot is damaged")?;
    restore(&app, bundle, body.map_or_else(Parts::default, |Json(p)| p))
}
