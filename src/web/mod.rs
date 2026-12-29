//! Web UI and JSON API, served from the Pi. The UI is three embedded files; the API
//! edits the show store and sends the same `Command`s stdin does. `/ws` streams the
//! scope points (binary) and now-playing status (JSON text).

mod access;
mod backup;

use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context};
use axum::body::Bytes;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, DefaultBodyLimit, Multipart, Path, Query, Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use base64::Engine as _;
use chrono::NaiveDateTime;
use serde::{Deserialize, Serialize};

use crate::beacon::Beacon;
use crate::calibration::Distortion;
use crate::config::Config;
use crate::control::{Axis, CalOp, Command};
use crate::optimizer;
use crate::preview;
use crate::program::NowPlaying;
use crate::scope::{Scope, View};
use crate::show::{
    check_score, clean_text, slug, strip_unsafe, unique_id, Board, Entry, Event, Group, Item, Show, ShowStore, ENTRIES_MAX, ITEM_SCALE,
    NAME_MAX, TEXT_MAX, UNIT_MAX,
};
use crate::source::{anim, pings, Content, Effects, FxSource, Source, SvgSource, TestPattern};

#[derive(Clone)]
pub struct App {
    pub store: Arc<ShowStore>,
    pub commands: Sender<Command>,
    pub now: Arc<Mutex<NowPlaying>>,
    pub scope: Arc<Scope>,
    pub cfg: Arc<Config>,
    /// Who has the panel open; filled in by `/ws` as browsers come and go.
    pub sessions: Arc<Sessions>,
    /// The Pi's supply and temperature, sampled every second (`crate::power`).
    pub power: Arc<Mutex<crate::power::Report>>,
    /// The panel's password (`access::Password`).
    pub password: Arc<access::Password>,
}

pub use access::Password;

/// What's playing, with the host's power report alongside, as the page's status updates.
fn status(app: &App) -> serde_json::Value {
    let now = app.now.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let mut v = serde_json::to_value(now).unwrap_or_default();
    if let Some(m) = v.as_object_mut() {
        let power = app.power.lock().unwrap_or_else(|e| e.into_inner()).clone();
        m.insert("power".into(), serde_json::to_value(power).unwrap_or_default());
        if let Some(radio) = crate::sdr::get() {
            m.insert("radio".into(), serde_json::to_value(radio.snapshot()).unwrap_or_default());
        }
        if let Some(f) = crate::fetch::get() {
            m.insert("fetch".into(), serde_json::to_value(f.rows()).unwrap_or_default());
            m.insert("feeds".into(), serde_json::to_value(crate::feed::states(&app.store, &f)).unwrap_or_default());
        }
    }
    v
}

/// The browsers with the control panel open. Each one holds `/ws` open for as long as its
/// page is loaded, so the live sockets are the sessions. The address is the one the socket
/// came from, which is the browser's own on a club LAN (behind a proxy it would be the
/// proxy's, and this program isn't meant to be run behind one).
#[derive(Default)]
pub struct Sessions {
    live: Mutex<Vec<Live>>,
    next: AtomicU64,
}

struct Live {
    id: u64,
    ip: IpAddr,
    since: Instant,
}

#[derive(Serialize)]
struct SessionView {
    ip: String,
    /// How long it's been connected.
    seconds: u64,
}

impl Sessions {
    /// Adds a session. It leaves again when the guard drops, however the socket ends.
    fn join(self: &Arc<Self>, ip: IpAddr) -> Joined {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        self.lock().push(Live { id, ip, since: Instant::now() });
        Joined { sessions: self.clone(), id }
    }

    /// Longest-connected first, so the list doesn't reshuffle as pages come and go.
    fn view(&self) -> Vec<SessionView> {
        let mut live = self.lock();
        live.sort_by_key(|l| l.id);
        live.iter().map(|l| SessionView { ip: l.ip.to_string(), seconds: l.since.elapsed().as_secs() }).collect()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Live>> {
        self.live.lock().unwrap_or_else(|e| e.into_inner())
    }
}

struct Joined {
    sessions: Arc<Sessions>,
    id: u64,
}

impl Drop for Joined {
    fn drop(&mut self) {
        self.sessions.lock().retain(|l| l.id != self.id);
    }
}

/// Binds now (so a busy port fails at startup) and serves on a background thread.
pub fn spawn(app: App, bind: &str, portal: &str) -> anyhow::Result<SocketAddr> {
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
    let listener = rt
        .block_on(tokio::net::TcpListener::bind(bind))
        .with_context(|| format!("web UI: can't listen on {bind}"))?;
    let addr = listener.local_addr()?;
    let password = app.password.clone();
    let router = router(app, password);
    // Served with the connect info, so `/ws` can tell the panel which addresses are on it.
    let service = router.into_make_service_with_connect_info::<SocketAddr>();
    std::thread::Builder::new().name("web".into()).spawn(move || {
        if let Err(e) = rt.block_on(async { axum::serve(listener, service).await }) {
            eprintln!("web UI stopped: {e}");
        }
    })?;
    access::spawn_portal(portal, addr.port());
    Ok(addr)
}

fn router(app: App, password: Arc<Password>) -> Router {
    Router::new()
        .route("/", get(|| async { page() }))
        .route("/app.js", get(|| async { asset("text/javascript; charset=utf-8", include_str!("app.js")) }))
        .route("/style.css", get(|| async { asset("text/css; charset=utf-8", include_str!("style.css")) }))
        .route("/ws", get(ws))
        .route("/api/state", get(state))
        .route("/api/network", get(network))
        .route("/api/network/ethernet", put(access::put_ethernet))
        .route("/api/network/wifi", get(access::wifi_scan).post(access::wifi_join))
        .route("/api/password", put(access::set_password))
        .route("/api/signals", put(set_signals))
        .route("/api/marks/{name}", put(update_mark))
        .route("/api/control", post(control))
        .route("/api/take", post(take))
        .route("/api/preview", post(preview_content))
        .route("/api/preview/envelope", post(preview_envelope))
        .route("/api/fetch", post(test_fetch))
        .route("/api/feed/preview", post(preview_feed))
        .route("/api/items", post(create_item))
        .route("/api/items/{id}", put(update_item).delete(delete_item))
        .route("/api/items/{id}/preview", get(preview_item))
        .route("/api/order", put(reorder))
        .route("/api/groups", post(create_group))
        .route("/api/groups/{group}", put(update_group).delete(delete_group))
        .route("/api/groups/{group}/items", post(create_member))
        .route("/api/groups/{group}/items/{id}", put(update_member).delete(delete_member))
        .route("/api/groups/{group}/items/{id}/preview", get(preview_member))
        .route("/api/groups/{group}/items/{id}/move", post(move_member))
        .route("/api/groups/{group}/order", put(reorder_members))
        .route("/api/events", post(create_event))
        .route("/api/events/{id}", put(update_event).delete(delete_event))
        .route("/api/boards", post(create_board))
        .route("/api/boards/{id}", get(get_board).put(update_board).delete(delete_board))
        .route("/api/boards/{id}/feed", put(set_feed))
        .route("/api/boards/{id}/entries", post(upsert_entry))
        .route("/api/boards/{id}/entries/{name}", delete(delete_entry))
        .route("/api/media", get(list_media).post(upload_media))
        .route("/api/media/{name}", delete(delete_media))
        .route("/api/maps/{name}", get(map_plan))
        .route("/api/backup", get(backup::download))
        .route("/api/restore", post(backup::restore_upload))
        .route("/api/snapshots", get(backup::list).post(backup::save))
        .route("/api/snapshots/{name}", get(backup::download_snapshot).delete(backup::delete_snapshot))
        .route("/api/snapshots/{name}/restore", post(backup::restore_snapshot))
        .layer(DefaultBodyLimit::max(10 * 1024 * 1024))
        .layer(middleware::from_fn_with_state(password, guard))
        .with_state(app)
}

/// The page, stamped with this build so the UI can tell when it's out of date.
fn page() -> Response {
    static PAGE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let html = PAGE.get_or_init(|| include_str!("index.html").replace("{{BUILD}}", crate::BUILD));
    ([(header::CONTENT_TYPE, "text/html; charset=utf-8"), (header::CACHE_CONTROL, "no-cache")], html.as_str()).into_response()
}

fn asset(content_type: &'static str, body: &'static str) -> Response {
    ([(header::CONTENT_TYPE, content_type), (header::CACHE_CONTROL, "no-cache")], body).into_response()
}

/// Refuses cross-site requests, then checks the optional shared password (HTTP Basic,
/// any user name; empty = open).
///
/// Cross-site: a web page open in the DJ's browser could otherwise send commands to the Pi
/// using the browser's access (CSRF), or open the live websocket. Browsers send `Origin`
/// on those requests; it must name this host. Scripts and score feeds send no `Origin`.
async fn guard(State(password): State<Arc<Password>>, headers: HeaderMap, req: Request, next: Next) -> Response {
    if let Some(origin) = headers.get(header::ORIGIN) {
        let host = headers.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("");
        let from = origin.to_str().ok().and_then(|o| o.split_once("://")).map_or("", |(_, h)| h);
        if from.is_empty() || from != host {
            return (StatusCode::FORBIDDEN, "cross-site request refused").into_response();
        }
    }
    let given = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Basic "))
        .and_then(|b| base64::engine::general_purpose::STANDARD.decode(b).ok())
        .and_then(|d| String::from_utf8(d).ok());
    let ok = password.accepts(given.as_deref().and_then(|c| c.split_once(':')).map(|(_, p)| p));
    // Only a password actually tried counts for the self-check: a browser's first request
    // comes without one, and with none set there's nothing to get wrong.
    if given.is_some() && password.is_set() {
        crate::health::password(ok);
    }
    if ok {
        let feed = is_feed(&req, &headers);
        let response = next.run(req).await;
        if feed && response.status().is_success() {
            crate::health::fed();
        }
        response
    } else {
        (StatusCode::UNAUTHORIZED, [(header::WWW_AUTHENTICATE, "Basic realm=\"HRV Laser\"")], "password required").into_response()
    }
}

/// A score-feed post: a board or mark update from a script, not the panel. Browsers send
/// `Origin` with every POST and PUT; scripts and scorekeeping systems don't.
fn is_feed(req: &Request, headers: &HeaderMap) -> bool {
    let path = req.uri().path();
    let write = matches!(*req.method(), axum::http::Method::POST | axum::http::Method::PUT);
    write && !headers.contains_key(header::ORIGIN) && (path.starts_with("/api/boards/") || path.starts_with("/api/marks/"))
}

/// Errors go back to the UI as 400 with a readable message.
struct ApiError(anyhow::Error);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (StatusCode::BAD_REQUEST, format!("{:#}", self.0)).into_response()
    }
}

impl<E: Into<anyhow::Error>> From<E> for ApiError {
    fn from(e: E) -> Self {
        Self(e.into())
    }
}

type ApiResult<T> = Result<T, ApiError>;

#[derive(Serialize)]
struct StateView {
    build: &'static str,
    show: Show,
    /// What's playing, with the power report under "power".
    now: serde_json::Value,
    patterns: &'static [&'static str],
    /// Points each tooth of the corners pattern is held, first to last.
    corner_teeth: [u16; 8],
    animations: &'static [&'static str],
    /// Each animation's own smoothing (%), in the same order.
    animation_smoothings: Vec<f32>,
    media: Vec<String>,
    /// Whether the panel asks for a password, and where it was set.
    password: access::PasswordView,
    /// The colour channels free for signals (by name), empty unless the output is the Helios.
    signal_channels: Vec<&'static str>,
    /// Text defaults from the config, which per-item letter height and speed adjust.
    text: crate::source::TextConfig,
}

async fn state(State(app): State<App>) -> ApiResult<Json<StateView>> {
    Ok(Json(StateView {
        build: crate::BUILD,
        show: app.store.read().clone(),
        now: status(&app),
        patterns: TestPattern::NAMES,
        corner_teeth: crate::source::test_pattern::CORNER_TEETH,
        animations: anim::NAMES,
        animation_smoothings: anim::NAMES.iter().map(|n| (anim::smoothing(n) * 100.0).round()).collect(),
        text: app.cfg.text.clone(),
        media: media_files(&app.store)?,
        password: access::PasswordView::of(&app.password),
        signal_channels: app.cfg.signal_channels().into_iter().map(|i| crate::signals::CHANNELS[i]).collect(),
    }))
}

#[derive(Serialize)]
struct NetworkView {
    #[serde(flatten)]
    network: crate::net::Report,
    /// What the Ethernet port does; None when it isn't set up for it (`scripts/network-setup.sh`).
    ethernet: Option<access::EthernetMode>,
    /// The browsers on the panel right now, this one among them.
    sessions: Vec<SessionView>,
}

/// What the host's network looks like, and who else has the panel open. Gathering it reads
/// files and may run `nmcli`, so it happens off the async threads and is cached briefly.
async fn network(State(app): State<App>) -> ApiResult<Json<NetworkView>> {
    let (network, ethernet) = tokio::task::spawn_blocking(|| (crate::net::cached(), access::ethernet_mode())).await?;
    Ok(Json(NetworkView { network, ethernet, sessions: app.sessions.view() }))
}

#[derive(Deserialize)]
struct SignalsUpdate {
    #[serde(flatten)]
    signals: crate::signals::Signals,
    /// What's wired to a channel, by its name; `""` clears it, and any left out stay.
    #[serde(default)]
    names: crate::signals::Names,
}

/// `PUT /api/signals`: what each spare colour channel sends (`crate::signals::Signals`), and
/// optionally what they're called.
async fn set_signals(State(app): State<App>, Json(SignalsUpdate { signals: s, names }): Json<SignalsUpdate>) -> ApiResult<StatusCode> {
    s.check(app.cfg.output.pps)?;
    let free = app.cfg.signal_channels();
    let given: Vec<String> = names.keys().cloned().collect();
    let names = crate::signals::clean_names(names)?;
    if let Some(name) = given.iter().find(|n| !free.iter().any(|&i| crate::signals::CHANNELS[i] == n.as_str())) {
        return Err(anyhow!("{name} isn't free to name: it carries the laser, or this output has no colour channels").into());
    }
    for (i, (name, sig)) in crate::signals::CHANNELS.iter().zip(s.channels()).enumerate() {
        if sig.is_some() && !free.contains(&i) {
            return Err(anyhow!("{name} isn't free for a signal: it carries the laser, or this output has no colour channels").into());
        }
    }
    app.store.update(|show| {
        show.settings.signals = s;
        show.settings.signal_names.retain(|c, _| !given.contains(c));
        show.settings.signal_names.extend(names);
        Ok(())
    })?;
    Ok(StatusCode::NO_CONTENT)
}

/// `PUT /api/marks/{name}`: what changes on the named map mark; anything left out stays.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MarkUpdate {
    x: Option<f32>,
    y: Option<f32>,
    on: Option<bool>,
}

/// Moves or switches the named mark (a fox, say) on every map item that has one, in groups
/// too: how a scorekeeping feed shows a fox found or moved. Items rebuild on air at once.
async fn update_mark(State(app): State<App>, Path(name): Path<String>, Json(u): Json<MarkUpdate>) -> ApiResult<Json<Vec<String>>> {
    let changed = app.store.update(|show| {
        let mut changed = Vec::new();
        let items = show.items.iter_mut().chain(show.groups.iter_mut().flat_map(|g| g.items.iter_mut()));
        for item in items {
            if !matches!(item.content, Content::Pings { .. }) {
                continue;
            }
            let mut list = item.content.marks();
            let Some(m) = list.iter_mut().find(|m| !m.name.is_empty() && m.name.to_lowercase() == name.to_lowercase()) else { continue };
            m.x = u.x.unwrap_or(m.x);
            m.y = u.y.unwrap_or(m.y);
            m.on = u.on.unwrap_or(m.on);
            m.clamp();
            if let Content::Pings { marks, booth, .. } = &mut item.content {
                (*marks, *booth) = (Some(list), None);
            }
            changed.push(item.id.clone());
        }
        if changed.is_empty() {
            bail!("no map has a mark called {name:?}");
        }
        Ok(changed)
    })?;
    Ok(Json(changed))
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase")]
enum Control {
    Next,
    Prev,
    Release,
    Play { id: String },
    /// `{"action": "group", "id": "fun"}`: play only this group's items until hold is turned
    /// off; `"slot"`: the playlist item it's done from, if any.
    Group { id: String, slot: Option<String> },
    Hold { on: bool },
    Blackout { on: bool },
    Rest { percent: f32 },
    Size { percent: f32 },
    Scale { x: f32, y: f32 },
    Offset { x: f32, y: f32 },
    Flip { axis: Axis },
    Swap,
    /// `{"action": "rotate", "degrees": -2.5}`
    Rotate { degrees: f32 },
    /// `{"action": "zone", "left": -1, "right": 1, "bottom": -0.2, "top": 1}` (the scan field
    /// is −1..1 each way; the laser is off outside the zone)
    Zone { left: f32, right: f32, bottom: f32, top: f32 },
    /// `{"action": "distort", "which": "keystone_v", "value": 0.1}`
    Distort { which: Distortion, value: f32 },
    /// `{"action": "calibration", "op": "save"}` (or revert, forget)
    Calibration { op: CalOp },
    /// Laser timing, `{"action": "shift", "us": -500}`
    Shift { us: i64 },
    /// Corner dwell measured with the corners pattern, `{"action": "corner", "points": 7}`;
    /// null = back to the config's.
    Corner { points: Option<u16> },
}

async fn control(State(app): State<App>, Json(c): Json<Control>) -> ApiResult<StatusCode> {
    let cmd = match c {
        Control::Next => Command::Next,
        Control::Prev => Command::Prev,
        Control::Release => Command::Release,
        Control::Play { id } => Command::Play(id),
        Control::Group { id, slot } => {
            // Checked here so the DJ hears why nothing happened.
            let show = app.store.read();
            let g = show.group(&id).ok_or_else(|| anyhow!("no group {id:?}"))?;
            if g.playable(&show).is_empty() {
                return Err(anyhow!("group {} has nothing playable yet", g.name).into());
            }
            Command::PlayGroup(id, slot)
        }
        Control::Hold { on } => Command::Hold(on),
        Control::Blackout { on } => Command::Blackout(on),
        Control::Rest { percent } => {
            // Validate here so the DJ sees a bad value; the engine saves it.
            if !(0.0..=crate::show::MAX_REST_PERCENT).contains(&percent) {
                return Err(anyhow!("rest must be 0 to {} %", crate::show::MAX_REST_PERCENT).into());
            }
            Command::Rest(percent)
        }
        Control::Size { percent } => {
            let range = crate::show::SHOW_SCALE;
            if !range.contains(&(percent / 100.0)) {
                return Err(anyhow!("size must be {:.0} to {:.0} %", range.start() * 100.0, range.end() * 100.0).into());
            }
            Command::Size(percent)
        }
        Control::Scale { x, y } => Command::Scale(x, y),
        Control::Offset { x, y } => Command::Offset(x, y),
        Control::Flip { axis } => Command::Flip(axis),
        Control::Swap => Command::Swap,
        Control::Rotate { degrees } => Command::Rotate(degrees),
        Control::Zone { left, right, bottom, top } => Command::Zone(left, right, bottom, top),
        Control::Distort { which, value } => Command::Distort(which, value),
        Control::Calibration { op } => Command::Calibration(op),
        Control::Shift { us } => {
            let max = crate::calibration::MAX_LASER_SHIFT_US;
            if !(-max..=max).contains(&us) {
                return Err(anyhow!("laser timing must be within ±{max} µs").into());
            }
            Command::Shift(us)
        }
        Control::Corner { points } => {
            let max = crate::calibration::MAX_CORNER_POINTS;
            if points.is_some_and(|n| !(1..=max).contains(&n)) {
                return Err(anyhow!("corners can be held 1 to {max} points").into());
            }
            Command::Corner(points)
        }
    };
    send(&app, cmd)
}

fn send(app: &App, cmd: Command) -> ApiResult<StatusCode> {
    app.commands.send(cmd).map_err(|_| anyhow!("engine stopped"))?;
    Ok(StatusCode::NO_CONTENT)
}

/// Content as JSON, optionally with `"effects": {...}`.
async fn take(State(app): State<App>, Json(b): Json<PreviewBody>) -> ApiResult<StatusCode> {
    let mut content = b.content;
    clean_content(&mut content)?;
    // Build once here so a bad take is reported to the DJ, not just logged on the Pi.
    content.build(&app.cfg, &app.store)?;
    let scale = b.scale.map_or(1.0, item_scale);
    let smoothing = item_smoothing(b.smoothing);
    send(&app, if b.effects.is_none() && scale == 1.0 && smoothing.is_none() { Command::Take(content) } else { Command::TakeWith(content, b.effects, scale, smoothing) })
}

/// Previews at the size the item will be drawn (its own size × the show's), with its effects
/// and smoothing (unset = its kind's).
/// What a preview draws: a group slot previews as the first thing it would play, smoothed
/// as that is; anything else as itself, at its smoothing or its kind's.
fn preview_slot(app: &App, content: &Content, smoothing: Option<f32>) -> ApiResult<(Content, f32)> {
    Ok(match content {
        Content::Group { group, .. } => {
            let show = app.store.read();
            let g = show.group(group).ok_or_else(|| anyhow!("no group {group:?}"))?;
            let first = *g.playable(&show).first().ok_or_else(|| anyhow!("group {} has nothing playable yet", g.name))?;
            (g.items[first].content.clone(), g.items[first].smoothing())
        }
        c => (c.clone(), smoothing.unwrap_or_else(|| c.default_smoothing())),
    })
}

/// The slot's source, with its effects (bar a random one, picked afresh each run: previews
/// show the item without it), and the moment a still preview shows it at.
fn preview_source(app: &App, content: &Content, effects: &Effects) -> ApiResult<(Box<dyn Source>, Duration)> {
    let (content, t) = content.for_preview(&app.cfg.text);
    let mut src = content.build(&app.cfg, &app.store)?;
    let effects = effects.without_random();
    if !effects.is_none() {
        src = Box::new(FxSource::open_ended(src, effects));
    }
    let t = src.preview_time().unwrap_or(t);
    Ok((src, t))
}

/// The optimizer's settings with the corner dwell in use, as the show draws.
fn drawn_with(app: &App) -> optimizer::OptimizerConfig {
    app.cfg.optimizer.calibrated(&app.now.lock().unwrap_or_else(|e| e.into_inner()).calibration)
}

/// The show's size (the Live tab's), which every item's size is a share of.
fn show_size(app: &App) -> f32 {
    app.now.lock().unwrap_or_else(|e| e.into_inner()).calibration.size
}

fn svg_response(app: &App, content: &Content, item_scale: f32, smoothing: Option<f32>, effects: &Effects) -> ApiResult<Response> {
    let (content, smoothing) = preview_slot(app, content, smoothing)?;
    let scale = item_scale * show_size(app);
    let (mut src, t) = preview_source(app, &content, effects)?;
    let lasts = src.duration().map_or(String::new(), |d| format!("{:.0}", d.as_secs_f32()));
    let drawing = src.drawing(t).scaled(scale);
    let frame = optimizer::optimize_for(&drawing, &drawn_with(app), app.cfg.output.pps, smoothing);
    let refresh = app.cfg.output.pps as f32 / frame.len().max(1) as f32;
    // Over 100 % some content runs off the field, and is cut off at its edge.
    let clipped = frame.iter().any(|p| p.pos.x.abs() > 1.0 || p.pos.y.abs() > 1.0);
    Ok((
        [
            (header::CONTENT_TYPE, "image/svg+xml".to_string()),
            (header::HeaderName::from_static("x-refresh-hz"), format!("{refresh:.0}")),
            (header::HeaderName::from_static("x-clipped"), clipped.to_string()),
            // Seconds it runs when it ends on its own (marquee pass, board visit, trace).
            (header::HeaderName::from_static("x-duration"), lasts),
        ],
        preview::frame_to_svg(&frame),
    )
        .into_response())
}

#[derive(Deserialize)]
struct PreviewQuery {
    /// Item size for an unsaved item being edited; default 1.
    scale: Option<f32>,
    /// Its smoothing, 0 to 1; default its kind's.
    smoothing: Option<f32>,
}

/// Content as JSON, optionally with `"effects": {...}` alongside its fields.
#[derive(Deserialize)]
struct PreviewBody {
    #[serde(flatten)]
    content: Content,
    #[serde(default)]
    effects: Effects,
    /// For a take: its size, as an item's (× the show size). Default 1.
    #[serde(default)]
    scale: Option<f32>,
    /// For a take: its smoothing, as an item's. Default its kind's.
    #[serde(default)]
    smoothing: Option<f32>,
}

async fn preview_content(State(app): State<App>, Query(q): Query<PreviewQuery>, Json(b): Json<PreviewBody>) -> ApiResult<Response> {
    svg_response(&app, &b.content, item_scale(q.scale.unwrap_or(1.0)), item_smoothing(q.smoothing), &b.effects)
}

/// Item sizes (%) and smoothings (%) the envelope is charted at.
const ENVELOPE_SIZES: std::ops::RangeInclusive<u32> = 1..=20; // × 10 %
const ENVELOPE_SMOOTHINGS: std::ops::RangeInclusive<u32> = 0..=10; // × 10 %

/// One envelope at a time: it keeps every core but one busy for up to a second or two.
static ENVELOPE_TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The refresh rate the content would get at each item size and smoothing, for the editor's
/// Size × Smoothing pad: `hz[smoothing][size]`. A moving slide is charted at its slowest of
/// three moments; a still one at its preview. Also where it starts to run off the field
/// (`clip_from`, % or null) and its kind's own smoothing (%). Same body as `/api/preview`;
/// its size and smoothing are ignored.
async fn preview_envelope(State(app): State<App>, Json(b): Json<PreviewBody>) -> ApiResult<Json<serde_json::Value>> {
    let _turn = ENVELOPE_TURN.lock().await;
    let job = tokio::task::spawn_blocking(move || -> ApiResult<serde_json::Value> {
        let (content, default_smoothing) = preview_slot(&app, &b.content, None)?;
        let (mut src, t) = preview_source(&app, &content, &b.effects)?;
        let moments = if src.is_static() {
            vec![t]
        } else if let Some(d) = src.duration() {
            vec![t, d / 3, d * 2 / 3]
        } else {
            vec![t, t + Duration::from_millis(1500), t + Duration::from_secs(3)]
        };
        let size = show_size(&app);
        let drawings: Vec<_> = moments.iter().map(|&m| src.drawing(m).scaled(size)).collect();
        // How far out it reaches at 100 %: past the field's edge (1) it's cut off.
        let reach = drawings.iter().flat_map(|d| &d.paths).flat_map(|p| &p.points).fold(0.0f32, |r, p| r.max(p.x.abs()).max(p.y.abs()));
        let sizes: Vec<f32> = ENVELOPE_SIZES.map(|i| i as f32 / 10.0).collect();
        let smoothings: Vec<f32> = ENVELOPE_SMOOTHINGS.map(|i| i as f32 / 10.0).collect();
        let hz = optimizer::refresh_grid(&drawings, &drawn_with(&app), app.cfg.output.pps, &sizes, &smoothings);
        let pct = |v: f32| (v * 100.0).round();
        Ok(serde_json::json!({
            "sizes": sizes.iter().map(|&k| pct(k)).collect::<Vec<_>>(),
            "smoothings": smoothings.iter().map(|&k| pct(k)).collect::<Vec<_>>(),
            "hz": hz.iter().map(|row| row.iter().map(|h| (h * 10.0).round() / 10.0).collect::<Vec<_>>()).collect::<Vec<_>>(),
            "clip_from": (reach > 1e-6).then(|| (100.0 / reach).floor()).filter(|&c| c <= 200.0),
            "default_smoothing": pct(default_smoothing),
            "moments": moments.len(),
        }))
    });
    Ok(Json(job.await.map_err(|e| anyhow!("envelope: {e}"))??))
}

/// A map's outline and the box its marks are placed in, for the editor to place marks on
/// by tapping. Field coordinates (-1 to 1, y up), rounded.
async fn map_plan(State(app): State<App>, Path(name): Path<String>) -> ApiResult<Json<serde_json::Value>> {
    let path = app.store.media_path(&name)?;
    if !path.exists() {
        return Err(anyhow!("no media {name:?}").into());
    }
    let svg = app.cfg.svg.clone();
    let plan = tokio::task::spawn_blocking(move || -> anyhow::Result<pings::MapPlan> {
        pings::MapPlan::new(&name, SvgSource::load(&path, &svg)?.into_drawing())
    })
    .await
    .map_err(|e| anyhow!("map: {e}"))??;
    let r = |v: f32| (f64::from(v) * 1e4).round() / 1e4;
    let paths: Vec<serde_json::Value> = plan
        .outline
        .paths
        .iter()
        .map(|p| serde_json::json!({ "closed": p.closed, "points": p.points.iter().map(|q| [r(q.x), r(q.y)]).collect::<Vec<_>>() }))
        .collect();
    Ok(Json(serde_json::json!({ "lo": [r(plan.lo.x), r(plan.lo.y)], "hi": [r(plan.hi.x), r(plan.hi.y)], "paths": paths })))
}

#[derive(Deserialize)]
struct FetchBody {
    url: String,
    #[serde(default)]
    headers: Vec<String>,
}

/// The editor's Fetch button: the answer now, to pick a value from. It's kept, so the
/// item's preview shows the value before the item is saved.
async fn test_fetch(Json(b): Json<FetchBody>) -> ApiResult<Json<serde_json::Value>> {
    let (url, headers) = crate::source::api::clean_request(&b.url, &b.headers)?;
    let req = crate::fetch::Request { url, headers };
    let (req, got) = tokio::task::spawn_blocking(move || {
        let got = crate::fetch::fetch(&req);
        (req, got)
    })
    .await
    .map_err(|e| anyhow!("fetch: {e}"))?;
    if let Some(f) = crate::fetch::get() {
        f.record(&req, &got);
    }
    Ok(Json(match got {
        Ok(crate::fetch::Body::Json(v)) => serde_json::json!({ "ok": true, "json": v }),
        Ok(crate::fetch::Body::Text(t)) => serde_json::json!({ "ok": true, "text": t.chars().take(4000).collect::<String>() }),
        Err(e) => serde_json::json!({ "ok": false, "error": e }),
    }))
}

#[derive(Deserialize)]
struct NewItem {
    #[serde(default = "yes")]
    enabled: bool,
    #[serde(default)]
    seconds: f32,
    #[serde(default = "one")]
    scale: f32,
    #[serde(default)]
    smoothing: Option<f32>,
    #[serde(default)]
    effects: Effects,
    content: Content,
}

fn yes() -> bool {
    true
}

fn one() -> f32 {
    1.0
}

/// Sizes outside the range are clamped rather than refused: a slider can't do harm.
fn item_scale(s: f32) -> f32 {
    if s.is_finite() { s.clamp(*ITEM_SCALE.start(), *ITEM_SCALE.end()) } else { 1.0 }
}

/// Smoothing outside 0 to 1 is clamped, as sizes are; not a number = the kind's.
fn item_smoothing(s: Option<f32>) -> Option<f32> {
    s.filter(|s| s.is_finite()).map(|s| s.clamp(0.0, optimizer::SMOOTHEST))
}

/// A name from outside (team, board, event, group): cleaned and upper-cased.
fn clean_name(s: &str, what: &str) -> anyhow::Result<String> {
    let name = clean_text(s, NAME_MAX, false, what)?.to_uppercase();
    if name.chars().count() > NAME_MAX {
        bail!("{what} is too long in capitals; the limit is {NAME_MAX}");
    }
    Ok(name)
}

/// A board's unit (may be empty; a leading space is deliberate, so no trimming).
fn clean_unit(s: &str) -> anyhow::Result<String> {
    let unit = strip_unsafe(s, false).trim_end().to_string();
    if unit.chars().count() > UNIT_MAX {
        bail!("unit is longer than {UNIT_MAX} characters");
    }
    Ok(unit)
}

/// Capital height for text: from small print to half the field.
fn clamp_height(h: f32) -> f32 {
    if h.is_finite() { h.clamp(0.05, 1.0) } else { 0.4 }
}

/// Scroll speed, field units per second: from a crawl to a few letters a blink.
fn clamp_speed(s: f32) -> f32 {
    if s.is_finite() { s.clamp(0.1, 6.0) } else { 1.0 }
}

fn clamp_y(y: f32) -> f32 {
    if y.is_finite() { y.clamp(-1.0, 1.0) } else { 0.0 }
}

/// Cleans the free text inside content before it's stored.
fn clean_content(content: &mut Content) -> anyhow::Result<()> {
    match content {
        Content::Text { text, height, y, .. } => {
            *text = clean_text(text, TEXT_MAX, true, "text")?;
            *height = height.map(clamp_height);
            *y = y.map(clamp_y);
        }
        Content::Marquee { text, height, speed, y, .. } => {
            *text = clean_text(text, TEXT_MAX, true, "text")?;
            *height = height.map(clamp_height);
            *speed = speed.map(clamp_speed);
            *y = y.map(clamp_y);
        }
        Content::Leaderboard { speed, per_visit, per_page, .. } => {
            *speed = speed.map(clamp_speed);
            *per_visit = (*per_visit).min(50);
            *per_page = (*per_page).clamp(1, 4);
        }
        Content::Leaders { speed, top, .. } => {
            *speed = speed.map(clamp_speed);
            *top = (*top).clamp(1, 10);
        }
        Content::Pings { .. } => {
            // Always stored as a list, whichever way it came in.
            let mut list = content.marks();
            if list.len() > pings::MAX_MARKS {
                bail!("a map takes {} marks at most", pings::MAX_MARKS);
            }
            let mut seen = std::collections::HashSet::new();
            for m in &mut list {
                m.clamp();
                if !m.name.trim().is_empty() {
                    m.name = clean_text(&m.name, NAME_MAX, false, "mark name")?;
                } else {
                    m.name.clear();
                }
                if !m.name.is_empty() && !seen.insert(m.name.to_lowercase()) {
                    bail!("two marks are called {:?}: a name has to find just one", m.name);
                }
            }
            if let Content::Pings { marks, booth, .. } = content {
                (*marks, *booth) = (Some(list), None);
            }
        }
        Content::Cw { text, wpm, .. } => {
            *text = clean_text(text, TEXT_MAX, false, "text")?.to_uppercase();
            if !text.chars().any(|c| crate::source::cw::code(c).is_some()) {
                bail!("nothing in that text can be sent in Morse");
            }
            *wpm = if wpm.is_finite() { wpm.clamp(*crate::source::cw::WPM_RANGE.start(), *crate::source::cw::WPM_RANGE.end()) } else { crate::source::cw::DEFAULT_WPM };
        }
        Content::Countdown { after_text, .. } => *after_text = clean_text(after_text, NAME_MAX, false, "after-text")?,
        Content::Proprioception(c) => *c = c.clone().sanitized(),
        Content::Radio(r) => *r = r.clone().sanitized(),
        Content::Api(a) => *a = a.clone().cleaned()?,
        _ => {}
    }
    Ok(())
}

/// Whether content can go in the show as it is: its media, group, event or board exists.
/// `in_group`: content for a group member, which can't itself be a group.
fn check_content(app: &App, content: &Content, show: &Show, in_group: bool) -> anyhow::Result<()> {
    match content {
        // An empty group is fine to slot in; it's skipped until it has something to play.
        Content::Group { group, .. } => {
            if in_group {
                bail!("a group can't contain a group");
            }
            if show.group(group).is_none() {
                bail!("no group {group:?}");
            }
            return Ok(());
        }
        c if c.media_file().is_some_and(|f| !app.store.media_path(f).is_ok_and(|p| p.exists())) => {
            bail!("no media file {:?}; upload it first", c.media_file().unwrap_or_default())
        }
        Content::Animation { name } => {
            anim::build(name)?;
        }
        Content::Pattern { name } => {
            TestPattern::parse(name)?;
        }
        _ => {}
    }
    if !content.playable(show) {
        bail!("{} refers to something that doesn't exist", content.label(show));
    }
    Ok(())
}

/// The main playlist (`group` None) or a group's members.
fn list_mut<'a>(show: &'a mut Show, group: Option<&str>) -> anyhow::Result<&'a mut Vec<Item>> {
    match group {
        None => Ok(&mut show.items),
        Some(g) => Ok(&mut show.groups.iter_mut().find(|x| x.id == g).ok_or_else(|| anyhow!("no group {g:?}"))?.items),
    }
}

fn add_item(app: &App, group: Option<&str>, mut new: NewItem) -> ApiResult<Json<Item>> {
    clean_content(&mut new.content)?;
    let item = app.store.update(|show| {
        check_content(app, &new.content, show, group.is_some())?;
        let base: String = new.content.label(show).chars().take(24).collect();
        let list = list_mut(show, group)?;
        let id = unique_id(&base, list.iter().map(|i| i.id.as_str()));
        let item = Item { id, enabled: new.enabled, seconds: new.seconds.max(0.0), scale: item_scale(new.scale), smoothing: item_smoothing(new.smoothing), content: new.content, effects: new.effects };
        list.push(item.clone());
        Ok(item)
    })?;
    Ok(Json(item))
}

fn replace_item(app: &App, group: Option<&str>, id: String, mut item: Item) -> ApiResult<StatusCode> {
    item.id = id.clone();
    item.seconds = item.seconds.max(0.0);
    item.scale = item_scale(item.scale);
    item.smoothing = item_smoothing(item.smoothing);
    clean_content(&mut item.content)?;
    app.store.update(|show| {
        check_content(app, &item.content, show, group.is_some())?;
        let slot = list_mut(show, group)?.iter_mut().find(|i| i.id == id).ok_or_else(|| anyhow!("no item {id:?}"))?;
        *slot = item;
        Ok(())
    })?;
    Ok(StatusCode::NO_CONTENT)
}

fn remove_item(app: &App, group: Option<&str>, id: &str) -> ApiResult<StatusCode> {
    app.store.update(|show| {
        let list = list_mut(show, group)?;
        let before = list.len();
        list.retain(|i| i.id != id);
        if list.len() == before {
            bail!("no item {id:?}");
        }
        Ok(())
    })?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct Order {
    ids: Vec<String>,
}

fn order_items(app: &App, group: Option<&str>, order: Order) -> ApiResult<StatusCode> {
    app.store.update(|show| {
        let list = list_mut(show, group)?;
        let mut sorted = Vec::with_capacity(list.len());
        for id in &order.ids {
            let pos = list.iter().position(|i| &i.id == id).ok_or_else(|| anyhow!("no item {id:?}"))?;
            sorted.push(list.remove(pos));
        }
        if !list.is_empty() {
            bail!("order must list every item");
        }
        *list = sorted;
        Ok(())
    })?;
    Ok(StatusCode::NO_CONTENT)
}

fn item_preview(app: &App, group: Option<&str>, id: &str) -> ApiResult<Response> {
    let content = {
        let show = app.store.read();
        let list = match group {
            None => &show.items,
            Some(g) => &show.group(g).ok_or_else(|| anyhow!("no group {g:?}"))?.items,
        };
        list.iter().find(|i| i.id == id).map(|i| (i.content.clone(), i.scale, i.smoothing, i.effects.clone())).ok_or_else(|| anyhow!("no item {id:?}"))?
    };
    svg_response(app, &content.0, content.1, content.2, &content.3)
}

async fn create_item(State(app): State<App>, Json(new): Json<NewItem>) -> ApiResult<Json<Item>> {
    add_item(&app, None, new)
}

async fn update_item(State(app): State<App>, Path(id): Path<String>, Json(item): Json<Item>) -> ApiResult<StatusCode> {
    replace_item(&app, None, id, item)
}

async fn delete_item(State(app): State<App>, Path(id): Path<String>) -> ApiResult<StatusCode> {
    remove_item(&app, None, &id)
}

async fn reorder(State(app): State<App>, Json(order): Json<Order>) -> ApiResult<StatusCode> {
    order_items(&app, None, order)
}

async fn preview_item(State(app): State<App>, Path(id): Path<String>) -> ApiResult<Response> {
    item_preview(&app, None, &id)
}

async fn create_member(State(app): State<App>, Path(group): Path<String>, Json(new): Json<NewItem>) -> ApiResult<Json<Item>> {
    add_item(&app, Some(&group), new)
}

async fn update_member(State(app): State<App>, Path((group, id)): Path<(String, String)>, Json(item): Json<Item>) -> ApiResult<StatusCode> {
    replace_item(&app, Some(&group), id, item)
}

async fn delete_member(State(app): State<App>, Path((group, id)): Path<(String, String)>) -> ApiResult<StatusCode> {
    remove_item(&app, Some(&group), &id)
}

#[derive(Deserialize)]
struct Move {
    /// The group it goes to, and how many items come before it there.
    to: String,
    index: usize,
}

/// `{"id"}`: what it's called there.
async fn move_member(State(app): State<App>, Path((group, id)): Path<(String, String)>, Json(m): Json<Move>) -> ApiResult<Json<serde_json::Value>> {
    let id = app.store.update(|show| show.move_member(&group, &id, &m.to, m.index))?;
    Ok(Json(serde_json::json!({ "id": id })))
}

async fn reorder_members(State(app): State<App>, Path(group): Path<String>, Json(order): Json<Order>) -> ApiResult<StatusCode> {
    order_items(&app, Some(&group), order)
}

async fn preview_member(State(app): State<App>, Path((group, id)): Path<(String, String)>) -> ApiResult<Response> {
    item_preview(&app, Some(&group), &id)
}

#[derive(Deserialize)]
struct GroupFields {
    name: String,
    #[serde(default)]
    shuffle: bool,
}

async fn create_group(State(app): State<App>, Json(f): Json<GroupFields>) -> ApiResult<Json<Group>> {
    let name = clean_name(&f.name, "group name")?;
    let group = app.store.update(|show| {
        let id = unique_id(&name, show.groups.iter().map(|g| g.id.as_str()));
        let g = Group { id, name, shuffle: f.shuffle, items: vec![] };
        show.groups.push(g.clone());
        Ok(g)
    })?;
    Ok(Json(group))
}

/// Renames a group or changes how it picks (in turn or shuffled); its members are edited
/// separately.
async fn update_group(State(app): State<App>, Path(id): Path<String>, Json(f): Json<GroupFields>) -> ApiResult<StatusCode> {
    let name = clean_name(&f.name, "group name")?;
    app.store.update(|show| {
        let g = show.groups.iter_mut().find(|g| g.id == id).ok_or_else(|| anyhow!("no group {id:?}"))?;
        g.name = name;
        g.shuffle = f.shuffle;
        Ok(())
    })?;
    Ok(StatusCode::NO_CONTENT)
}

async fn delete_group(State(app): State<App>, Path(id): Path<String>) -> ApiResult<StatusCode> {
    app.store.update(|show| {
        users(show, |c| matches!(c, Content::Group { group, .. } if *group == id))?;
        let before = show.groups.len();
        show.groups.retain(|g| g.id != id);
        if show.groups.len() == before {
            bail!("no group {id:?}");
        }
        Ok(())
    })?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct EventFields {
    name: String,
    start: NaiveDateTime,
    end: NaiveDateTime,
    /// Left out = as it was, null = none.
    #[serde(default, deserialize_with = "given")]
    beacon: Option<Option<Beacon>>,
}

/// Tells a field that's null (`Some(None)`) from one left out (`None`, by its default).
fn given<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<Option<T>>, D::Error> {
    Option::deserialize(d).map(Some)
}

/// The beacon an event should have: cleaned, and on a channel that's free here. One that
/// isn't changing passes whatever its channel, so an event brought over from another laser
/// can still be edited (its beacon just isn't sent here).
fn check_beacon(given: Option<Option<Beacon>>, had: Option<Beacon>, free: &[usize]) -> anyhow::Result<Option<Beacon>> {
    let Some(b) = given else { return Ok(had) };
    let b = b.map(Beacon::cleaned).transpose()?;
    if let Some(new) = b.as_ref().filter(|_| b != had) {
        if !free.contains(&(new.channel as usize)) {
            let name = crate::signals::CHANNELS[new.channel as usize];
            bail!("{name} isn't free for a beacon: it carries the laser, or this output has no colour channels");
        }
    }
    Ok(b)
}

/// The event's cleaned name, if its fields are acceptable.
fn check_event(f: &EventFields) -> anyhow::Result<String> {
    let name = clean_name(&f.name, "event name")?;
    if f.end <= f.start {
        bail!("event must end after it starts");
    }
    Ok(name)
}

async fn create_event(State(app): State<App>, Json(f): Json<EventFields>) -> ApiResult<Json<Event>> {
    let name = check_event(&f)?;
    let beacon = check_beacon(f.beacon, None, &app.cfg.signal_channels())?;
    let event = app.store.update(|show| {
        let id = unique_id(&name, show.events.iter().map(|e| e.id.as_str()));
        let e = Event { id, name, start: f.start, end: f.end, beacon };
        show.events.push(e.clone());
        Ok(e)
    })?;
    Ok(Json(event))
}

async fn update_event(State(app): State<App>, Path(id): Path<String>, Json(f): Json<EventFields>) -> ApiResult<StatusCode> {
    let name = check_event(&f)?;
    app.store.update(|show| {
        let e = show.events.iter_mut().find(|e| e.id == id).ok_or_else(|| anyhow!("no event {id:?}"))?;
        let beacon = check_beacon(f.beacon, e.beacon.take(), &app.cfg.signal_channels())?;
        (e.name, e.start, e.end, e.beacon) = (name, f.start, f.end, beacon);
        Ok(())
    })?;
    Ok(StatusCode::NO_CONTENT)
}

/// Refuses to delete events/boards/media/groups the playlist or a group still uses.
fn users(show: &Show, uses: impl Fn(&Content) -> bool) -> anyhow::Result<()> {
    let mut found: Vec<String> = show.items.iter().filter(|i| uses(&i.content)).map(|i| i.id.clone()).collect();
    for g in &show.groups {
        found.extend(g.items.iter().filter(|i| uses(&i.content)).map(|i| format!("{} (in group {})", i.id, g.name)));
    }
    if !found.is_empty() {
        bail!("still used by: {}", found.join(", "));
    }
    Ok(())
}

async fn delete_event(State(app): State<App>, Path(id): Path<String>) -> ApiResult<StatusCode> {
    app.store.update(|show| {
        users(show, |c| matches!(c, Content::Countdown { event, .. } if *event == id))?;
        let before = show.events.len();
        show.events.retain(|e| e.id != id);
        if show.events.len() == before {
            bail!("no event {id:?}");
        }
        Ok(())
    })?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct NewBoard {
    title: String,
    #[serde(default)]
    unit: String,
    #[serde(default)]
    ascending: bool,
}

async fn create_board(State(app): State<App>, Json(b): Json<NewBoard>) -> ApiResult<Json<Board>> {
    let title = clean_name(&b.title, "board title")?;
    let unit = clean_unit(&b.unit)?;
    let board = app.store.update(|show| {
        let id = unique_id(&title, show.boards.iter().map(|b| b.id.as_str()));
        let board = Board { id, title, ascending: b.ascending, unit, entries: vec![], feed: None };
        show.boards.push(board.clone());
        Ok(board)
    })?;
    Ok(Json(board))
}

async fn get_board(State(app): State<App>, Path(id): Path<String>) -> ApiResult<Json<Board>> {
    Ok(Json(app.store.read().board(&id).cloned().ok_or_else(|| anyhow!("no board {id:?}"))?))
}

async fn update_board(State(app): State<App>, Path(id): Path<String>, Json(mut board): Json<Board>) -> ApiResult<StatusCode> {
    board.id = id.clone();
    board.title = clean_name(&board.title, "board title")?;
    board.unit = clean_unit(&board.unit)?;
    if board.entries.len() > ENTRIES_MAX {
        return Err(anyhow!("{} entries; a board holds at most {ENTRIES_MAX}", board.entries.len()).into());
    }
    let mut seen = std::collections::HashSet::new();
    for e in &mut board.entries {
        e.name = clean_name(&e.name, "team name")?;
        check_score(e.score).with_context(|| format!("entry {:?}", e.name))?;
        if !seen.insert(e.name.clone()) {
            return Err(anyhow!("team {:?} is listed twice", e.name).into());
        }
    }
    app.store.update(|show| {
        let slot = show.boards.iter_mut().find(|b| b.id == id).ok_or_else(|| anyhow!("no board {id:?}"))?;
        // The feed is set on its own (`set_feed`), so a script that replaces the board keeps it.
        board.feed = slot.feed.take();
        *slot = board;
        Ok(())
    })?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct FeedPreview {
    feed: crate::feed::Feed,
    #[serde(default)]
    ascending: bool,
    /// Ask the API again, rather than read the answer it last gave.
    #[serde(default)]
    fetch: bool,
    /// Pick the list and columns that look like a scoreboard.
    #[serde(default)]
    guess: bool,
}

/// `POST /api/feed/preview`: the lists in an API's answer and the board a feed would make of
/// it, before anything is saved.
async fn preview_feed(Json(b): Json<FeedPreview>) -> ApiResult<Json<serde_json::Value>> {
    let mut feed = b.feed.cleaned()?;
    let req = feed.request();
    let cached = crate::fetch::get().and_then(|f| f.body(&req)).filter(|_| !b.fetch);
    let body = match cached {
        Some(body) => body,
        None => {
            let r = req.clone();
            let got = tokio::task::spawn_blocking(move || crate::fetch::fetch(&r)).await.map_err(|e| anyhow!("fetch: {e}"))?;
            if let Some(f) = crate::fetch::get() {
                f.record(&req, &got);
            }
            match got {
                Ok(body) => Arc::new(body),
                Err(e) => return Ok(Json(serde_json::json!({ "error": e, "tables": [], "entries": [], "notes": [], "feed": feed }))),
            }
        }
    };
    let tables = crate::feed::tables(&body);
    if let (true, Some(t)) = (b.guess, tables.first()) {
        feed.rows = t.path.clone();
        feed.name = t.name.clone().unwrap_or_default();
        feed.score = t.score.clone().unwrap_or_default();
    }
    let (entries, notes, error) = match (&*body, tables.is_empty()) {
        (crate::fetch::Body::Text(_), _) => (vec![], vec![], Some("the answer isn't JSON".to_string())),
        (_, true) if b.guess => (vec![], vec![], Some("no list of teams in the answer".into())),
        _ => match feed.read(&body, b.ascending) {
            Ok((e, n)) => (e, n, None),
            Err(e) => (vec![], vec![], Some(e)),
        },
    };
    Ok(Json(serde_json::json!({ "error": error, "tables": tables, "entries": entries, "notes": notes, "feed": feed })))
}

/// `PUT /api/boards/{id}/feed`: where the board's scores come from; `null` for by hand.
async fn set_feed(State(app): State<App>, Path(id): Path<String>, Json(feed): Json<Option<crate::feed::Feed>>) -> ApiResult<StatusCode> {
    let feed = feed.map(crate::feed::Feed::cleaned).transpose()?;
    let req = feed.as_ref().map(crate::feed::Feed::request);
    app.store.update(|show| {
        show.boards.iter_mut().find(|b| b.id == id).ok_or_else(|| anyhow!("no board {id:?}"))?.feed = feed;
        Ok(())
    })?;
    // The preview's answer goes up now; the fetch thread carries on from there.
    if let (Some(req), Some(f)) = (req, crate::fetch::get()) {
        crate::feed::apply(&app.store, &f, &req);
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn delete_board(State(app): State<App>, Path(id): Path<String>) -> ApiResult<StatusCode> {
    app.store.update(|show| {
        users(show, |c| c.board_id() == Some(id.as_str()))?;
        let before = show.boards.len();
        show.boards.retain(|b| b.id != id);
        if show.boards.len() == before {
            bail!("no board {id:?}");
        }
        Ok(())
    })?;
    Ok(StatusCode::NO_CONTENT)
}

/// Set a score (`score`) or change it (`add`, e.g. +1 for a fox found). Creates the entry if new.
#[derive(Deserialize)]
struct EntryUpdate {
    name: String,
    score: Option<f64>,
    add: Option<f64>,
}

async fn upsert_entry(State(app): State<App>, Path(id): Path<String>, Json(u): Json<EntryUpdate>) -> ApiResult<Json<Entry>> {
    let name = clean_name(&u.name, "team name")?;
    let entry = app.store.update(|show| {
        let b = show.boards.iter_mut().find(|b| b.id == id).ok_or_else(|| anyhow!("no board {id:?}"))?;
        if b.entries.len() >= ENTRIES_MAX && !b.entries.iter().any(|e| e.name == name) {
            bail!("board is full ({ENTRIES_MAX} teams)");
        }
        let old = b.entries.iter().find(|e| e.name == name).map_or(0.0, |e| e.score);
        let score = check_score(match (u.score, u.add) {
            (Some(s), _) => s,
            (None, Some(d)) => old + d,
            (None, None) => bail!("give a score or an amount to add"),
        })?;
        let e = Entry { name: name.clone(), score };
        b.upsert(e.clone());
        Ok(e)
    })?;
    Ok(Json(entry))
}

async fn delete_entry(State(app): State<App>, Path((id, name)): Path<(String, String)>) -> ApiResult<StatusCode> {
    app.store.update(|show| {
        let b = show.boards.iter_mut().find(|b| b.id == id).ok_or_else(|| anyhow!("no board {id:?}"))?;
        b.entries.retain(|e| e.name != name);
        Ok(())
    })?;
    Ok(StatusCode::NO_CONTENT)
}

fn media_files(store: &ShowStore) -> anyhow::Result<Vec<String>> {
    let mut names: Vec<String> = std::fs::read_dir(store.media_dir())?
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| crate::show::is_media_name(n))
        .collect();
    names.sort();
    Ok(names)
}

async fn list_media(State(app): State<App>) -> ApiResult<Json<Vec<String>>> {
    Ok(Json(media_files(&app.store)?))
}

/// Only ILDA files that read cleanly and stay within the limits.
pub(crate) fn check_ilda(name: &str, data: &[u8]) -> anyhow::Result<()> {
    crate::source::ilda::parse(data).with_context(|| format!("{name} isn't a usable ILDA file"))?;
    Ok(())
}

/// Only SVGs the laser can actually draw, at a detail it can keep up with.
fn check_svg(app: &App, name: &str, data: &[u8]) -> anyhow::Result<()> {
    const MAX_POINTS: usize = 20_000;
    let drawing = SvgSource::from_data(data, name.to_string(), &app.cfg.svg).with_context(|| format!("{name} isn't a usable SVG"))?.into_drawing();
    let points: usize = drawing.paths.iter().map(|p| p.points.len()).sum();
    if points > MAX_POINTS {
        bail!("{name} is too detailed for the laser ({points} points, limit {MAX_POINTS}); simplify it");
    }
    Ok(())
}

async fn upload_media(State(app): State<App>, mut form: Multipart) -> ApiResult<Json<String>> {
    while let Some(field) = form.next_field().await? {
        let Some(orig) = field.file_name().map(str::to_string) else { continue };
        let data: Bytes = field.bytes().await?;
        let (stem, ext) = orig.rsplit_once('.').unwrap_or((orig.as_str(), ""));
        let ilda = ext.eq_ignore_ascii_case("ild");
        let stem = if slug(stem).is_empty() { "drawing".to_string() } else { slug(stem) };
        let name = format!("{stem}.{}", if ilda { "ild" } else { "svg" });
        if ilda { check_ilda(&orig, &data)? } else { check_svg(&app, &orig, &data)? }
        std::fs::write(app.store.media_path(&name)?, &data)?;
        return Ok(Json(name));
    }
    Err(anyhow!("no file in upload").into())
}

async fn delete_media(State(app): State<App>, Path(name): Path<String>) -> ApiResult<StatusCode> {
    users(&app.store.read(), |c| c.media_file() == Some(name.as_str()))?;
    std::fs::remove_file(app.store.media_path(&name)?).with_context(|| format!("no media file {name:?}"))?;
    Ok(StatusCode::NO_CONTENT)
}

async fn ws(ws: WebSocketUpgrade, ConnectInfo(who): ConnectInfo<SocketAddr>, State(app): State<App>) -> Response {
    ws.on_upgrade(move |socket| async move {
        let _session = app.sessions.join(who.ip());
        stream(socket, app).await;
    })
}

/// Scope points every 33 ms (binary, see `scope::ScopePoint`), status every ~250 ms (JSON).
/// The browser picks the view by sending the text "dac" (Setup tab) or "floor" (default).
async fn stream(mut socket: WebSocket, app: App) {
    const MAX_POINTS: usize = 4000;
    let mut cursor = 0;
    let mut view = View::Floor;
    let mut tick = tokio::time::interval(Duration::from_millis(33));
    let mut n: u32 = 0;
    loop {
        tokio::select! {
            _ = tick.tick() => {
                let mut buf = Vec::new();
                app.scope.read_since(&mut cursor, MAX_POINTS, view, &mut buf);
                if !buf.is_empty() && socket.send(Message::Binary(buf.into())).await.is_err() {
                    break;
                }
                n = n.wrapping_add(1);
                if n % 8 == 1 {
                    let Ok(json) = serde_json::to_string(&status(&app)) else { continue };
                    if socket.send(Message::Text(json.into())).await.is_err() {
                        break;
                    }
                }
            }
            msg = socket.recv() => match msg {
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                Some(Ok(Message::Text(t))) => match t.as_str() {
                    "dac" => view = View::Dac,
                    "floor" => view = View::Floor,
                    _ => {}
                },
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dac::helios::Channel;

    #[test]
    fn an_events_beacon_stays_unless_given_and_only_goes_on_a_free_channel() {
        let fields = |beacon: &str| -> EventFields {
            serde_json::from_str(&format!(r#"{{"name":"E","start":"2027-08-06T10:00:00","end":"2027-08-06T12:00:00"{beacon}}}"#)).unwrap()
        };
        let on = |channel: &str| fields(&format!(r#","beacon":{{"channel":"{channel}","text":"MOE"}}"#)).beacon;
        let free = [0, 2, 3];
        let blue = check_beacon(on("blue"), None, &free).unwrap();
        assert_eq!(blue.as_ref().map(|b| b.channel), Some(Channel::Blue));
        assert_eq!(check_beacon(fields("").beacon, blue.clone(), &free).unwrap(), blue, "a script that only sets times leaves it");
        assert_eq!(check_beacon(fields(r#","beacon":null"#).beacon, blue.clone(), &free).unwrap(), None);
        assert!(check_beacon(on("green"), blue.clone(), &free).is_err(), "green carries the laser");
        assert_eq!(check_beacon(on("blue"), blue.clone(), &[]).unwrap(), blue, "unchanged: the event can still be edited");
        assert!(check_beacon(on("blue"), None, &[]).is_err());
    }

    #[test]
    fn signals_and_channel_names_come_in_one_body_and_names_are_optional() {
        let u: SignalsUpdate = serde_json::from_str(r#"{"blue":{"mode":"morse","text":"K0HRV","wpm":18},"names":{"red":"lamp"}}"#).unwrap();
        assert!(u.signals.blue.is_some() && u.signals.red.is_none());
        assert_eq!(u.names["red"], "lamp");
        let u: SignalsUpdate = serde_json::from_str(r#"{"red":{"mode":"on"}}"#).unwrap();
        assert!(u.signals.red.is_some() && u.names.is_empty(), "as scripts written before names send it");
    }
}
