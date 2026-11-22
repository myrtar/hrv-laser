//! Getting to the panel: its password, the captive portal on port 80, and the network
//! controls on the Setup tab (the Ethernet port's mode, joining Wi-Fi).

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::RwLock;

use anyhow::{anyhow, bail, Context};
use axum::extract::{connect_info::Connected, ConnectInfo, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::serve::IncomingStream;
use axum::Json;
use serde::{Deserialize, Serialize};

use super::{ApiResult, App};
use crate::setup::wifi::{Network, Nmcli, Wifi};

// ---------- password ----------

/// The panel's password. One set from the Setup tab lives in `show/web-password` (kept out
/// of backups and readable only by the show's user) and wins; until there is one, the
/// config's `[web] password` applies. Empty = no password.
pub struct Password {
    file: PathBuf,
    current: RwLock<(String, Source)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    /// Set on the Setup tab.
    Panel,
    /// `[web] password` in the config file.
    Config,
}

/// Shortest password the panel will set: anything shorter is a guess away.
pub const MIN_PASSWORD: usize = 6;

impl Password {
    pub fn load(data_dir: PathBuf, from_config: &str) -> Self {
        let file = data_dir.join("web-password");
        let current = match std::fs::read_to_string(&file) {
            Ok(s) => (s.trim_end_matches(['\r', '\n']).to_string(), Source::Panel),
            Err(_) => (from_config.to_string(), Source::Config),
        };
        Self { file, current: RwLock::new(current) }
    }

    /// Whether `given` is the password (always, when there's none). Compares every byte,
    /// so the time it takes doesn't tell how much of a guess was right.
    pub fn accepts(&self, given: Option<&str>) -> bool {
        let cur = self.current.read().unwrap_or_else(|e| e.into_inner());
        if cur.0.is_empty() {
            return true;
        }
        let Some(given) = given else { return false };
        let (a, b) = (cur.0.as_bytes(), given.as_bytes());
        a.len() == b.len() && a.iter().zip(b).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
    }

    pub fn is_set(&self) -> bool {
        !self.current.read().unwrap_or_else(|e| e.into_inner()).0.is_empty()
    }

    pub fn source(&self) -> Source {
        self.current.read().unwrap_or_else(|e| e.into_inner()).1
    }

    /// Sets it (empty = none), saved so a restart keeps it.
    pub fn set(&self, new: &str) -> anyhow::Result<()> {
        if !new.is_empty() && new.chars().count() < MIN_PASSWORD {
            bail!("a password needs {MIN_PASSWORD} characters or more");
        }
        if new.chars().count() > 128 || new.contains(['\r', '\n']) {
            bail!("that password won't work: one line, 128 characters at most");
        }
        write_private(&self.file, new).with_context(|| format!("saving {}", self.file.display()))?;
        *self.current.write().unwrap_or_else(|e| e.into_inner()) = (new.to_string(), Source::Panel);
        Ok(())
    }
}

/// Writes a file only its owner can read.
fn write_private(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)?;
    f.write_all(text.as_bytes())?;
    // An existing file keeps its old mode through `open`; make sure.
    std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o600))
}

#[derive(Serialize)]
pub struct PasswordView {
    set: bool,
    source: Source,
}

impl PasswordView {
    pub fn of(p: &Password) -> Self {
        Self { set: p.is_set(), source: p.source() }
    }
}

#[derive(Deserialize)]
pub struct PasswordBody {
    password: String,
}

/// `PUT /api/password {"password": "..."}`; `""` turns it off.
pub async fn set_password(State(app): State<App>, Json(b): Json<PasswordBody>) -> ApiResult<StatusCode> {
    app.password.set(&b.password)?;
    eprintln!("web: password {} from the panel", if b.password.is_empty() { "turned off" } else { "set" });
    Ok(StatusCode::NO_CONTENT)
}

// ---------- captive portal ----------

/// The address a connection came in on, so a redirect can point back at the same one.
#[derive(Clone, Copy)]
pub struct LocalAddr(pub SocketAddr);

impl Connected<IncomingStream<'_, tokio::net::TcpListener>> for LocalAddr {
    fn connect_info(stream: IncomingStream<'_, tokio::net::TcpListener>) -> Self {
        Self(stream.io().local_addr().unwrap_or_else(|_| SocketAddr::from(([0, 0, 0, 0], 0))))
    }
}

/// Port 80: every request is sent on to the panel, at the address it came in on. A phone
/// or laptop that's just been given an address by the Ethernet port checks for a captive
/// portal with a plain HTTP request to some well-known site; the port's DNS answers every
/// name with the Pi, so the check lands here, gets redirected, and the device opens the
/// panel by itself. On Wi-Fi it just makes `http://<pi>/` work.
pub async fn portal(State(panel_port): State<u16>, ConnectInfo(local): ConnectInfo<LocalAddr>) -> Response {
    let ip = local.0.ip();
    let host = if ip.is_ipv6() { format!("[{ip}]") } else { ip.to_string() };
    let to = format!("http://{host}:{panel_port}/");
    (StatusCode::FOUND, [(header::LOCATION, to.as_str()), (header::CACHE_CONTROL, "no-store")], format!("HRV Laser: {to}\n")).into_response()
}

/// Serves the redirect on `bind` (usually port 80) in the background. Port 80 needs the
/// right to bind low ports (the service grants it); without it, this says so and the panel
/// carries on at its own port.
pub fn spawn_portal(bind: &str, panel_port: u16) {
    if bind.is_empty() {
        return;
    }
    let bind = bind.to_string();
    let _ = std::thread::Builder::new().name("portal".into()).spawn(move || {
        let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
            Ok(rt) => rt,
            Err(e) => return eprintln!("portal: {e}"),
        };
        rt.block_on(async {
            let listener = match tokio::net::TcpListener::bind(&bind).await {
                Ok(l) => l,
                Err(e) => return eprintln!("portal: can't listen on {bind} ({e}); the panel is still on port {panel_port}"),
            };
            let app = axum::Router::new().fallback(portal).with_state(panel_port);
            eprintln!("portal: {bind} sends browsers to the panel");
            if let Err(e) = axum::serve(listener, app.into_make_service_with_connect_info::<LocalAddr>()).await {
                eprintln!("portal stopped: {e}");
            }
        });
    });
}

// ---------- network controls ----------

/// The NetworkManager profile `scripts/network-setup.sh` makes for the Ethernet port.
pub const ETHERNET_PROFILE: &str = "hrv-ethernet";
/// The port's own address while it's handing out addresses.
pub const SHARE_ADDRESS: &str = "10.42.0.1/24";

/// What the Ethernet port does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EthernetMode {
    /// Hands out an address to whatever plugs in, and sends its browser to the panel.
    Share,
    /// Joins the network it's plugged into, like any computer (the venue's wired network).
    Join,
}

/// The port's mode, or None when its profile hasn't been set up (not a Pi, or the setup
/// script hasn't run).
pub fn ethernet_mode() -> Option<EthernetMode> {
    let out = std::process::Command::new("nmcli").args(["--get-values", "ipv4.method", "connection", "show", ETHERNET_PROFILE]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(if String::from_utf8_lossy(&out.stdout).trim() == "shared" { EthernetMode::Share } else { EthernetMode::Join })
}

fn nmcli(args: &[&str]) -> anyhow::Result<String> {
    let out = std::process::Command::new("nmcli").args(args).output().context("nmcli won't run (this needs NetworkManager)")?;
    if !out.status.success() {
        bail!("{}", String::from_utf8_lossy(&out.stderr).lines().next().unwrap_or("nmcli failed").trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Switches the port, and brings it up in the new mode if a cable's in.
fn set_ethernet(mode: EthernetMode) -> anyhow::Result<()> {
    if ethernet_mode().is_none() {
        bail!("the Ethernet port isn't set up for this yet: run scripts/network-setup.sh on the Pi once");
    }
    match mode {
        EthernetMode::Share => nmcli(&["connection", "modify", ETHERNET_PROFILE, "ipv4.method", "shared", "ipv4.addresses", SHARE_ADDRESS])?,
        EthernetMode::Join => nmcli(&["connection", "modify", ETHERNET_PROFILE, "ipv4.method", "auto", "ipv4.addresses", ""])?,
    };
    // No cable: it comes up in the new mode when one's plugged in.
    if let Err(e) = nmcli(&["--wait", "15", "connection", "up", ETHERNET_PROFILE]) {
        let why = e.to_string();
        if !why.contains("carrier") && !why.contains("not available") {
            return Err(e);
        }
    }
    Ok(())
}

#[derive(Deserialize)]
pub struct EthernetBody {
    mode: EthernetMode,
}

/// `PUT /api/network/ethernet {"mode": "share" | "join"}`
pub async fn put_ethernet(Json(b): Json<EthernetBody>) -> ApiResult<StatusCode> {
    tokio::task::spawn_blocking(move || set_ethernet(b.mode)).await.map_err(|e| anyhow!("{e}"))??;
    eprintln!("network: Ethernet port now {}", if b.mode == EthernetMode::Share { "shares (hands out addresses)" } else { "joins the network it's plugged into" });
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /api/network/wifi`: the networks in range, strongest first, the one in use on top.
pub async fn wifi_scan() -> ApiResult<Json<Vec<Network>>> {
    Ok(Json(tokio::task::spawn_blocking(|| Nmcli.scan()).await.map_err(|e| anyhow!("{e}"))??))
}

#[derive(Deserialize)]
pub struct JoinBody {
    ssid: String,
    #[serde(default)]
    password: String,
}

#[derive(Serialize)]
pub struct Joined {
    address: Option<String>,
}

/// `POST /api/network/wifi {"ssid", "password"}`: joins it, and NetworkManager remembers it.
pub async fn wifi_join(Json(b): Json<JoinBody>) -> ApiResult<Json<Joined>> {
    if b.ssid.trim().is_empty() {
        return Err(anyhow!("which network?").into());
    }
    let ssid = b.ssid.clone();
    let address = tokio::task::spawn_blocking(move || Nmcli.join(&b.ssid, &b.password)).await.map_err(|e| anyhow!("{e}"))??;
    eprintln!("network: joined Wi-Fi {ssid:?}{}", address.as_deref().map_or(String::new(), |a| format!(" at {a}")));
    Ok(Json(Joined { address }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_panels_password_wins_and_survives_a_restart() {
        let dir = std::env::temp_dir().join(format!("hrv-password-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = Password::load(dir.clone(), "");
        assert!(!p.is_set() && p.accepts(None) && p.source() == Source::Config, "none: open");
        let p = Password::load(dir.clone(), "fromconfig");
        assert!(p.accepts(Some("fromconfig")) && !p.accepts(Some("fromconfih")) && !p.accepts(None) && !p.accepts(Some("from")));
        assert!(p.set("short").is_err(), "too short");
        p.set("hamradio73").unwrap();
        assert!(p.accepts(Some("hamradio73")) && !p.accepts(Some("fromconfig")) && p.source() == Source::Panel);
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(dir.join("web-password")).unwrap().permissions().mode() & 0o777, 0o600, "only the show's user can read it");
        let again = Password::load(dir.clone(), "fromconfig");
        assert!(again.accepts(Some("hamradio73")), "kept over the config's after a restart");
        again.set("").unwrap();
        assert!(Password::load(dir.clone(), "fromconfig").accepts(None), "turned off from the panel stays off");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
