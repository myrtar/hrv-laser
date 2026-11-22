//! Wi-Fi through NetworkManager's command line, which is what Raspberry Pi OS runs.
//!
//! Everything goes through `nmcli`: it scans, holds the PSK in its own keyring and saves the
//! network so the Pi rejoins it at boot, none of which this program should reinvent. The
//! commands run with their arguments passed straight through (no shell), so an SSID or a
//! password containing quotes, spaces or `;` is just text.

use std::process::Command;

use anyhow::{bail, Context, Result};

/// One network the radio can see.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct Network {
    pub ssid: String,
    /// Signal strength, 0-100, as nmcli reports it.
    pub signal: u8,
    /// "WPA2", "WPA3", "WPA2 802.1X", or empty for an open network.
    pub security: String,
    /// The one already in use.
    pub in_use: bool,
}

impl Network {
    pub fn open(&self) -> bool {
        self.security.is_empty() || self.security == "--"
    }

    /// Enterprise networks want a user name and often a certificate: more than one keyboard
    /// and a laser can ask for, so the screen turns them down instead of failing later.
    pub fn enterprise(&self) -> bool {
        self.security.contains("802.1X")
    }

    /// What the picker shows for the lock: the family, short enough to read on a wall.
    pub fn lock(&self) -> &str {
        if self.enterprise() {
            "802.1X"
        } else if self.open() {
            "OPEN"
        } else if self.security.contains("WPA3") {
            "WPA3"
        } else {
            "WPA"
        }
    }
}

/// Scanning and joining, kept behind a trait so the setup screen can be driven by a fake.
pub trait Wifi: Send + Sync {
    fn scan(&self) -> Result<Vec<Network>>;
    /// Joins the network, and reports the address it got if it has one by the time it returns.
    fn join(&self, ssid: &str, password: &str) -> Result<Option<String>>;
}

/// How long nmcli may spend on a scan or a join before it gives up, seconds. A join that
/// fails on a wrong password usually answers in well under this.
const WAIT: &str = "25";

pub struct Nmcli;

impl Nmcli {
    fn run(args: &[&str]) -> Result<String> {
        let out = Command::new("nmcli")
            .args(args)
            .output()
            .context("nmcli won't run (this needs NetworkManager; `sudo apt install network-manager`)")?;
        if !out.status.success() {
            // nmcli's own words are better than anything made up here: "Secrets were
            // required, but not provided", "No network with SSID ... found", and so on.
            let why = String::from_utf8_lossy(&out.stderr);
            bail!("{}", why.lines().next().unwrap_or("nmcli failed").trim());
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }
}

impl Wifi for Nmcli {
    fn scan(&self) -> Result<Vec<Network>> {
        let out = Self::run(&["--wait", WAIT, "--terse", "--fields", "IN-USE,SSID,SIGNAL,SECURITY", "device", "wifi", "list", "--rescan", "yes"])?;
        Ok(parse_scan(&out))
    }

    fn join(&self, ssid: &str, password: &str) -> Result<Option<String>> {
        let mut args = vec!["--wait", WAIT, "device", "wifi", "connect", ssid];
        if !password.is_empty() {
            args.extend(["password", password]);
        }
        Self::run(&args)?;
        Ok(address())
    }
}

/// The address the Wi-Fi interface is on, for the "you can reach the web UI here" line.
fn address() -> Option<String> {
    let status = Nmcli::run(&["--terse", "--fields", "DEVICE,TYPE", "device", "status"]).ok()?;
    let iface = status.lines().find_map(|l| {
        let f = fields(l);
        (f.len() >= 2 && f[1] == "wifi").then(|| f[0].clone())
    })?;
    let shown = Nmcli::run(&["--get-values", "IP4.ADDRESS", "device", "show", &iface]).ok()?;
    // "192.168.1.42/24" -> "192.168.1.42".
    shown.lines().next().map(|l| l.split('/').next().unwrap_or(l).trim().to_string()).filter(|s| !s.is_empty())
}

/// Splits one line of `nmcli --terse` output. Fields are separated by `:`, and a `:` or `\`
/// inside a value arrives backslash-escaped, so SSIDs with colons survive the trip.
pub fn fields(line: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut escaped = false;
    for c in line.chars() {
        match c {
            _ if escaped => {
                escaped = false;
                out.last_mut().unwrap().push(c);
            }
            '\\' => escaped = true,
            ':' => out.push(String::new()),
            _ => out.last_mut().unwrap().push(c),
        }
    }
    out
}

/// Turns `IN-USE:SSID:SIGNAL:SECURITY` lines into networks: strongest first, the one in use
/// at the top, hidden ones (no SSID) dropped, and one entry per name however many radios or
/// bands answer for it.
pub fn parse_scan(out: &str) -> Vec<Network> {
    let mut nets: Vec<Network> = Vec::new();
    for line in out.lines().filter(|l| !l.trim().is_empty()) {
        let f = fields(line);
        if f.len() < 4 {
            continue;
        }
        let ssid = f[1].trim().to_string();
        if ssid.is_empty() {
            continue;
        }
        let net = Network {
            ssid,
            signal: f[2].trim().parse().unwrap_or(0),
            security: f[3].trim().to_string(),
            in_use: f[0].trim() == "*",
        };
        match nets.iter_mut().find(|n| n.ssid == net.ssid) {
            // Two bands of the same network: keep the stronger reading, and the fact that
            // one of them is the one we're on.
            Some(seen) => {
                seen.in_use |= net.in_use;
                if net.signal > seen.signal {
                    seen.signal = net.signal;
                    seen.security = net.security;
                }
            }
            None => nets.push(net),
        }
    }
    nets.sort_by(|a, b| b.in_use.cmp(&a.in_use).then(b.signal.cmp(&a.signal)).then(a.ssid.cmp(&b.ssid)));
    nets
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_scan_strongest_first_and_folds_the_bands_together() {
        let out = "\
 :HAM VILLAGE:62:WPA2
*:clubhouse:44:WPA2
 :clubhouse:81:WPA2
 ::55:WPA2
 :open guest:30:
 :campus:70:WPA2 802.1X
";
        let nets = parse_scan(out);
        assert_eq!(nets.iter().map(|n| n.ssid.as_str()).collect::<Vec<_>>(), ["clubhouse", "campus", "HAM VILLAGE", "open guest"]);
        let club = &nets[0];
        assert_eq!((club.signal, club.in_use), (81, true), "the stronger band, still flagged as the one in use");
        assert!(nets.iter().all(|n| !n.ssid.is_empty()), "hidden networks can't be picked by name");
        assert!(nets[3].open() && nets[3].lock() == "OPEN");
        assert!(nets[1].enterprise() && !nets[1].open(), "a user name and a certificate: not for this screen");
    }

    #[test]
    fn a_colon_in_an_ssid_survives_nmclis_escaping() {
        let nets = parse_scan(r" :mesh\:5g:70:WPA3");
        assert_eq!(nets[0].ssid, "mesh:5g");
        assert_eq!(nets[0].lock(), "WPA3");
        assert_eq!(fields(r"a\\b:c"), ["a\\b", "c"], "an escaped backslash is one backslash");
    }

    #[test]
    fn rubbish_lines_are_skipped_rather_than_guessed_at() {
        assert!(parse_scan("\n  \nDevice 'wlan0' not found\n").is_empty());
        assert_eq!(parse_scan(" :net:not-a-number:WPA2")[0].signal, 0);
    }

}
