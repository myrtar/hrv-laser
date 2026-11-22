//! Setup mode: joining a Wi-Fi network with nothing but the laser and a keyboard.
//!
//! The Pi normally has no screen. Plug a USB keyboard into it and this takes the laser over
//! and uses it as one: it lists the networks the radio can see, takes a password, joins, and
//! shows the address the web UI is then on. The show is frozen while it's up and carries on
//! from the same place afterwards.
//!
//! Scanning and joining take seconds, so they run on their own threads and report back
//! through a channel; the engine polls, and the screen never stops being drawn.

pub mod keyboard;
pub mod wifi;

pub use keyboard::Key;

use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::font::FontName;
use crate::geom::Drawing;
use crate::source::{block, TextConfig};
use wifi::{Network, Wifi};

/// With nothing happening for this long, the laser goes back to the show: a keyboard left
/// plugged in at a club shouldn't be able to hold the show off the wall all night.
const IDLE: Duration = Duration::from_secs(90);
/// The same, once it's joined and there's nothing left to read.
const SETTLED: Duration = Duration::from_secs(20);
/// As much of an SSID as is worth putting on a wall.
const SSID_CHARS: usize = 16;
/// WPA's own limits on a pre-shared key.
const PSK_MIN: usize = 8;
const PSK_MAX: usize = 63;

/// Height of the setup text. Three short lines at this size fill the field.
const HEIGHT: f32 = 0.3;

enum State {
    Scanning,
    Pick { nets: Vec<Network>, at: usize },
    Password { net: Network, typed: String, show: bool, short: bool },
    Joining { ssid: String },
    Joined { ssid: String, ip: Option<String> },
    Problem { why: String, retry: Option<Network> },
}

/// A finished background job.
enum Done {
    Scan(Result<Vec<Network>, String>),
    Join(Result<Option<String>, String>),
}

pub struct Setup {
    wifi: Arc<dyn Wifi>,
    text: TextConfig,
    state: State,
    tx: Sender<Done>,
    rx: Receiver<Done>,
    /// When the screen last did anything, for the idle timeouts.
    touched: Instant,
    /// Set when the screen's contents changed, so the engine re-renders.
    changed: bool,
}

impl Setup {
    /// Opens setup mode, already scanning.
    pub fn new(wifi: Arc<dyn Wifi>, text: &TextConfig) -> Self {
        let (tx, rx) = channel();
        let mut setup = Self {
            wifi,
            text: TextConfig { height: HEIGHT, ..text.clone() },
            state: State::Scanning,
            tx,
            rx,
            touched: Instant::now(),
            changed: true,
        };
        setup.scan();
        setup
    }

    fn scan(&mut self) {
        self.go(State::Scanning);
        let (wifi, tx) = (self.wifi.clone(), self.tx.clone());
        let _ = std::thread::Builder::new()
            .name("setup-scan".into())
            .spawn(move || tx.send(Done::Scan(wifi.scan().map_err(|e| format!("{e:#}")))));
    }

    fn join(&mut self, net: &Network, psk: String) {
        self.go(State::Joining { ssid: net.ssid.clone() });
        let (wifi, tx, ssid) = (self.wifi.clone(), self.tx.clone(), net.ssid.clone());
        let _ = std::thread::Builder::new()
            .name("setup-join".into())
            .spawn(move || tx.send(Done::Join(wifi.join(&ssid, &psk).map_err(|e| format!("{e:#}")))));
    }

    /// Moves to a new screen. Anything that happens counts as activity, so a long scan or
    /// join never trips the idle timeout.
    fn go(&mut self, state: State) {
        self.state = state;
        self.touched = Instant::now();
        self.changed = true;
    }

    /// Takes in a keypress. False means setup mode is finished and the show should come back.
    pub fn key(&mut self, key: Key) -> bool {
        self.touched = Instant::now();
        self.changed = true;
        match &mut self.state {
            State::Scanning | State::Joining { .. } => return key != Key::Esc,
            State::Joined { .. } => return !matches!(key, Key::Esc | Key::Enter),
            State::Pick { nets, at } => {
                let n = nets.len();
                match key {
                    Key::Esc => return false,
                    Key::Up if n > 0 => *at = (*at + n - 1) % n,
                    Key::Down if n > 0 => *at = (*at + 1) % n,
                    Key::Enter => {
                        let Some(net) = nets.get(*at).cloned() else {
                            self.scan();
                            return true;
                        };
                        if net.enterprise() {
                            // A user name, and usually a certificate: not something to ask
                            // for here, and it would only fail at the end.
                            self.go(State::Problem { why: "needs a login, not just a password".into(), retry: None });
                        } else if net.open() {
                            self.join(&net, String::new());
                        } else {
                            self.go(State::Password { net, typed: String::new(), show: false, short: false });
                        }
                    }
                    // Nothing is being typed on this screen, so a letter can be a shortcut.
                    Key::Char('r' | 'R') => self.scan(),
                    _ => {}
                }
            }
            State::Password { net, typed, show, short } => match key {
                Key::Esc => {
                    self.scan();
                }
                Key::Tab => *show = !*show,
                Key::Backspace => {
                    typed.pop();
                    *short = false;
                }
                Key::Char(c) if typed.chars().count() < PSK_MAX => {
                    typed.push(c);
                    *short = false;
                }
                Key::Enter => {
                    if typed.chars().count() < PSK_MIN {
                        *short = true;
                    } else {
                        let (net, psk) = (net.clone(), typed.clone());
                        self.join(&net, psk);
                    }
                }
                _ => {}
            },
            State::Problem { retry, .. } => match key {
                Key::Esc => return false,
                Key::Enter => match retry.take() {
                    Some(net) => self.go(State::Password { net, typed: String::new(), show: false, short: false }),
                    None => self.scan(),
                },
                _ => {}
            },
        }
        true
    }

    /// Collects finished work and watches the clock. False means setup mode is finished.
    pub fn poll(&mut self) -> bool {
        while let Ok(done) = self.rx.try_recv() {
            match done {
                Done::Scan(Ok(nets)) if nets.is_empty() => {
                    self.go(State::Problem { why: "no networks in range".into(), retry: None })
                }
                Done::Scan(Ok(nets)) => self.go(State::Pick { nets, at: 0 }),
                Done::Scan(Err(why)) => self.go(State::Problem { why, retry: None }),
                Done::Join(result) => {
                    let ssid = match &self.state {
                        State::Joining { ssid } => ssid.clone(),
                        _ => String::new(),
                    };
                    match result {
                        Ok(ip) => self.go(State::Joined { ssid, ip }),
                        // Keep the network, so Enter goes straight back to typing its password.
                        Err(why) => {
                            let retry = match &self.state {
                                State::Joining { .. } => self.net(&ssid),
                                _ => None,
                            };
                            self.go(State::Problem { why, retry });
                        }
                    }
                }
            }
        }
        let idle = if matches!(self.state, State::Joined { .. }) { SETTLED } else { IDLE };
        self.touched.elapsed() < idle
    }

    /// The network of that name, to retry it without scanning again: from the picker's list
    /// if it's on screen, otherwise just its name (joining needs nothing more).
    fn net(&self, ssid: &str) -> Option<Network> {
        match &self.state {
            State::Pick { nets, .. } => nets.iter().find(|n| n.ssid == ssid).cloned(),
            _ => Some(Network { ssid: ssid.to_string(), security: "WPA2".into(), ..Default::default() }),
        }
    }

    /// True once since the last call: the screen changed and wants re-rendering.
    pub fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }

    /// What the laser shows: short lines, centred, biggest that fit.
    pub fn drawing(&self) -> Drawing {
        let lines = self.lines();
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        // Hershey while a password is on screen: the laser font draws lowercase as capitals,
        // and a password you can't read back properly is worse than a slower redraw.
        let font = if matches!(self.state, State::Password { .. }) { FontName::Hershey } else { FontName::Laser };
        Drawing { paths: block(&refs, &TextConfig { font, ..self.text.clone() }) }
    }

    fn lines(&self) -> Vec<String> {
        match &self.state {
            State::Scanning => vec!["WI-FI SETUP".into(), "LOOKING...".into()],
            State::Pick { nets, at } => {
                // A picker with nothing in it can't be reached, but the show should never go
                // down over a screen's worth of text either way.
                let Some(net) = nets.get((*at).min(nets.len().saturating_sub(1))) else {
                    return vec!["NO NETWORKS".into(), "ENTER RESCAN".into()];
                };
                vec![
                    clip(&net.ssid, SSID_CHARS),
                    format!("{}/{} {} {}%{}", at + 1, nets.len(), net.lock(), net.signal, if net.in_use { " ON" } else { "" }),
                    "^V PICK  ENTER  ESC".into(),
                ]
            }
            State::Password { net, typed, show, short } => {
                let count = typed.chars().count();
                let entry = if count == 0 {
                    "PASSWORD?".to_string()
                } else if *show {
                    clip(typed, SSID_CHARS + 4)
                } else {
                    "*".repeat(count.min(SSID_CHARS + 4))
                };
                let hint = if *short { format!("{PSK_MIN} CHARACTERS OR MORE") } else { "ENTER JOIN TAB SHOW".into() };
                vec![clip(&net.ssid, SSID_CHARS), entry, hint]
            }
            State::Joining { ssid } => vec!["JOINING".into(), clip(ssid, SSID_CHARS)],
            State::Joined { ssid, ip } => {
                let mut lines = vec![format!("ON {}", clip(ssid, SSID_CHARS))];
                match ip {
                    Some(ip) => lines.push(ip.clone()),
                    None => lines.push("NO ADDRESS YET".into()),
                }
                lines.push("ESC = SHOW".into());
                lines
            }
            State::Problem { why, retry } => vec![
                "NO LUCK".into(),
                short_reason(why),
                if retry.is_some() { "ENTER AGAIN  ESC SHOW".into() } else { "ENTER RESCAN  ESC SHOW".into() },
            ],
        }
    }

    /// One line for the web UI and `status`, so the DJ can see why the show is off the wall.
    pub fn status(&self) -> String {
        match &self.state {
            State::Scanning => "looking for networks".into(),
            State::Pick { nets, at } => format!("picking a network ({} of {})", at + 1, nets.len()),
            State::Password { net, typed, .. } => format!("password for {} ({} characters)", net.ssid, typed.chars().count()),
            State::Joining { ssid } => format!("joining {ssid}"),
            State::Joined { ssid, ip } => match ip {
                Some(ip) => format!("on {ssid}, address {ip}"),
                None => format!("on {ssid}"),
            },
            State::Problem { why, .. } => format!("no luck: {why}"),
        }
    }
}

/// Shortens to fit, marking where it was cut.
fn clip(s: &str, chars: usize) -> String {
    if s.chars().count() <= chars {
        return s.to_string();
    }
    s.chars().take(chars.saturating_sub(2)).chain("..".chars()).collect()
}

/// nmcli explains itself in a sentence; a wall has room for a few words. The cases worth
/// recognising are the ones a person can do something about.
fn short_reason(why: &str) -> String {
    let lower = why.to_lowercase();
    let known = [
        ("secrets were required", "WRONG PASSWORD"),
        ("802-11-wireless-security.psk", "WRONG PASSWORD"),
        ("no network with ssid", "NETWORK GONE"),
        ("not found", "NO WI-FI RADIO"),
        ("nmcli won't run", "NO NETWORKMANAGER"),
        ("timeout", "TIMED OUT"),
        ("timed out", "TIMED OUT"),
    ];
    match known.iter().find(|(needle, _)| lower.contains(needle)) {
        Some((_, short)) => (*short).to_string(),
        None => clip(&why.to_uppercase(), 28),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// A fake radio: answers at once, and remembers what it was asked to join.
    struct Fake {
        nets: Vec<Network>,
        joins: Mutex<Vec<(String, String)>>,
        fails: Option<String>,
    }

    impl Fake {
        fn new(names: &[&str]) -> Arc<Self> {
            let nets = names
                .iter()
                .enumerate()
                .map(|(i, n)| Network { ssid: (*n).to_string(), signal: 90 - i as u8, security: "WPA2".into(), in_use: false })
                .collect();
            Arc::new(Self { nets, joins: Mutex::new(Vec::new()), fails: None })
        }
    }

    impl Wifi for Fake {
        fn scan(&self) -> anyhow::Result<Vec<Network>> {
            Ok(self.nets.clone())
        }
        fn join(&self, ssid: &str, password: &str) -> anyhow::Result<Option<String>> {
            self.joins.lock().unwrap().push((ssid.to_string(), password.to_string()));
            match &self.fails {
                Some(why) => anyhow::bail!("{why}"),
                None => Ok(Some("192.168.1.42".into())),
            }
        }
    }

    /// Runs the setup screen until the background work it started has landed.
    fn settle(s: &mut Setup) {
        for _ in 0..200 {
            s.poll();
            if !matches!(s.state, State::Scanning | State::Joining { .. }) {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("the background job never finished: {}", s.status());
    }

    fn open(wifi: Arc<dyn Wifi>) -> Setup {
        let mut s = Setup::new(wifi, &TextConfig::default());
        settle(&mut s);
        s
    }

    fn type_in(s: &mut Setup, text: &str) {
        for c in text.chars() {
            assert!(s.key(Key::Char(c)));
        }
    }

    #[test]
    fn picks_a_network_takes_a_password_and_joins_it() {
        let fake = Fake::new(&["clubhouse", "HAM VILLAGE"]);
        let mut s = open(fake.clone());
        assert!(s.status().starts_with("picking"), "{}", s.status());
        assert!(s.key(Key::Down));
        assert_eq!(s.lines()[0], "HAM VILLAGE");
        assert!(s.key(Key::Up));
        assert_eq!(s.lines()[0], "clubhouse", "up and down go round the list");

        assert!(s.key(Key::Enter));
        type_in(&mut s, "hunt the fox");
        assert_eq!(s.lines()[1], "*".repeat(12), "a password isn't put on the wall");
        assert!(s.key(Key::Tab));
        assert_eq!(s.lines()[1], "hunt the fox", "unless it's asked for");

        assert!(s.key(Key::Enter));
        settle(&mut s);
        assert_eq!(*fake.joins.lock().unwrap(), [("clubhouse".to_string(), "hunt the fox".to_string())]);
        assert!(s.lines().contains(&"192.168.1.42".to_string()), "the address to reach the web UI on: {:?}", s.lines());
        assert!(!s.key(Key::Esc), "and then the show comes back");
    }

    #[test]
    fn a_short_password_is_turned_down_before_the_radio_is_troubled() {
        let fake = Fake::new(&["clubhouse"]);
        let mut s = open(fake.clone());
        assert!(s.key(Key::Enter));
        type_in(&mut s, "fox");
        assert!(s.key(Key::Enter));
        assert!(s.lines()[2].contains("8 CHARACTERS"), "{:?}", s.lines());
        assert!(fake.joins.lock().unwrap().is_empty(), "nothing was sent");
        // Typing more clears the complaint, and the key still goes through.
        type_in(&mut s, "hunting");
        assert_eq!(s.lines()[1], "*".repeat(10));
        assert!(s.key(Key::Backspace));
        assert_eq!(s.lines()[1], "*".repeat(9));
    }

    #[test]
    fn a_wrong_password_says_so_and_enter_tries_the_same_network_again() {
        let mut fake = Fake::new(&["clubhouse"]);
        Arc::get_mut(&mut fake).unwrap().fails = Some("Error: Secrets were required, but not provided".into());
        let mut s = open(fake.clone());
        assert!(s.key(Key::Enter));
        type_in(&mut s, "wrong password");
        assert!(s.key(Key::Enter));
        settle(&mut s);
        assert_eq!(s.lines()[1], "WRONG PASSWORD", "{:?}", s.lines());
        assert!(s.key(Key::Enter));
        assert_eq!(s.lines()[0], "clubhouse", "straight back to typing its password");
        assert_eq!(s.lines()[1], "PASSWORD?", "and not the one that failed");
    }

    #[test]
    fn an_open_network_needs_no_password_and_an_enterprise_one_is_turned_down() {
        let mut fake = Fake::new(&["guest", "campus"]);
        {
            let f = Arc::get_mut(&mut fake).unwrap();
            f.nets[0].security = String::new();
            f.nets[1].security = "WPA2 802.1X".into();
        }
        let mut s = open(fake.clone());
        assert!(s.key(Key::Enter));
        settle(&mut s);
        assert_eq!(*fake.joins.lock().unwrap(), [("guest".to_string(), String::new())], "joined with no password");

        let mut s = open(fake.clone());
        assert!(s.key(Key::Down));
        assert!(s.key(Key::Enter));
        assert_eq!(s.lines()[1], clip("NEEDS A LOGIN, NOT JUST A PASSWORD", 28));
        assert_eq!(fake.joins.lock().unwrap().len(), 1, "never attempted");
    }

    #[test]
    fn nothing_in_range_and_no_wifi_tool_both_say_what_to_do() {
        struct Empty;
        impl Wifi for Empty {
            fn scan(&self) -> anyhow::Result<Vec<Network>> {
                Ok(Vec::new())
            }
            fn join(&self, _: &str, _: &str) -> anyhow::Result<Option<String>> {
                unreachable!()
            }
        }
        let s = open(Arc::new(Empty));
        assert_eq!(s.lines()[1], "NO NETWORKS IN RANGE");
        assert!(s.lines()[2].contains("RESCAN"));

        struct Broken;
        impl Wifi for Broken {
            fn scan(&self) -> anyhow::Result<Vec<Network>> {
                anyhow::bail!("nmcli won't run (this needs NetworkManager)")
            }
            fn join(&self, _: &str, _: &str) -> anyhow::Result<Option<String>> {
                unreachable!()
            }
        }
        let s = open(Arc::new(Broken));
        assert_eq!(s.lines()[1], "NO NETWORKMANAGER");
        assert!(s.status().starts_with("no luck"), "{}", s.status());
    }

    #[test]
    fn every_screen_draws_something_and_fits_the_field() {
        let fake = Fake::new(&["a very long network name indeed"]);
        let mut s = open(fake);
        let screens = [
            State::Scanning,
            State::Pick { nets: vec![Network { ssid: "x".into(), ..Default::default() }], at: 0 },
            State::Password { net: Network { ssid: "x".into(), ..Default::default() }, typed: "a".repeat(PSK_MAX), show: true, short: true },
            State::Joining { ssid: "x".into() },
            State::Joined { ssid: "x".into(), ip: None },
            State::Problem { why: "something very long indeed that no wall could ever show".into(), retry: None },
        ];
        for screen in screens {
            s.state = screen;
            for line in s.lines() {
                assert!(line.chars().count() <= 28, "too long for the wall: {line:?}");
            }
            let d = s.drawing();
            assert!(!d.paths.is_empty(), "{:?} draws nothing", s.lines());
            let within = d.paths.iter().flat_map(|p| &p.points).all(|p| p.x.abs() <= 1.0 && p.y.abs() <= 1.0);
            assert!(within, "off the field: {:?}", s.lines());
        }
        // A long SSID is cut, not left to shrink the text to nothing.
        assert_eq!(clip("a very long network name indeed", SSID_CHARS).chars().count(), SSID_CHARS);
    }

    #[test]
    fn the_show_comes_back_if_the_keyboard_is_left_alone() {
        let mut s = open(Fake::new(&["clubhouse"]));
        assert!(s.poll(), "still wanted while someone is using it");
        s.touched = Instant::now() - IDLE - Duration::from_secs(1);
        assert!(!s.poll(), "left on the picker: the show takes the laser back");
        s.state = State::Joined { ssid: "clubhouse".into(), ip: None };
        s.touched = Instant::now() - SETTLED - Duration::from_secs(1);
        assert!(!s.poll(), "joined and read: back sooner");
    }
}
