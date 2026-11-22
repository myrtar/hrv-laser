//! What the host's network looks like, for the Setup tab: the interfaces, the addresses
//! and MACs in use, how each address was come by, and the Wi-Fi it's joined to.
//!
//! What the kernel knows is read from the kernel: `/sys/class/net` for the interfaces,
//! `getifaddrs` for their addresses, `/proc/net/route` for the gateways, the wireless ioctl
//! for the SSID. So the panel still fills in on a host with no NetworkManager (a dev box,
//! say). The DHCP lease is NetworkManager's to know, so that part comes
//! from `nmcli` when it's installed and is left out, said so, when it isn't.

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::Path;
use std::process::Command;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::setup::wifi::fields;

/// Everything the Setup tab shows about the host's network.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Report {
    /// Carrying an address first, then the rest; loopback last.
    pub interfaces: Vec<Interface>,
    /// Resolvers in use, from NetworkManager or `/etc/resolv.conf`.
    pub dns: Vec<String>,
    pub hostname: Option<String>,
    /// False when there's no `nmcli` to ask, so the UI can say why there's no lease.
    pub manager: bool,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Interface {
    pub name: String,
    /// "wifi", "wired", "loopback" or "other".
    pub kind: &'static str,
    pub up: bool,
    pub mac: Option<String>,
    /// With the prefix, as the kernel holds them: "192.168.1.42/24".
    pub addrs: Vec<String>,
    pub gateway: Option<String>,
    /// The network a Wi-Fi interface is joined to.
    pub ssid: Option<String>,
    /// The lease, when the address came from DHCP.
    pub dhcp: Option<Dhcp>,
    /// How the address is set, from the NetworkManager profile behind it: "DHCP", "static"
    /// or "shared" (the Pi hands out addresses on this port itself). Nothing when that's
    /// unknown (no NetworkManager, or no profile on the interface).
    pub method: Option<&'static str>,
}

/// The lease behind an address, as NetworkManager's DHCP client reports it.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Dhcp {
    /// The server that handed out the address.
    pub server: Option<String>,
    /// How long the lease was granted for.
    pub lease_seconds: Option<u64>,
    /// When it runs out, UTC.
    pub expires: Option<String>,
    /// The address the lease is for, which is normally the interface's.
    pub address: Option<String>,
}

/// How long a gathered report is served again before going back to the kernel and nmcli: a
/// few panels polling at once shouldn't each start a process.
const FRESH: Duration = Duration::from_secs(2);

/// The report, gathered at most every `FRESH`.
pub fn cached() -> Report {
    static LAST: Mutex<Option<(Instant, Report)>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, report)) = &*last {
        if at.elapsed() < FRESH {
            return report.clone();
        }
    }
    let report = gather();
    *last = Some((Instant::now(), report.clone()));
    report
}

/// Blocking: it reads a dozen small files and may run `nmcli`.
fn gather() -> Report {
    let mut interfaces = from_sysfs();
    let addrs = addresses();
    let routes = gateways(&read("/proc/net/route").unwrap_or_default());
    for i in &mut interfaces {
        i.addrs = addrs.get(&i.name).cloned().unwrap_or_default();
        i.gateway = routes.get(&i.name).cloned();
        if i.kind == "wifi" {
            i.ssid = ssid(&i.name);
        }
    }
    // An interface doing something comes first: the DJ wants the address the panel is on.
    interfaces.sort_by_key(|i| (i.kind == "loopback", i.addrs.is_empty(), !i.up, i.name.clone()));
    let mut report = Report { interfaces, hostname: read("/proc/sys/kernel/hostname"), ..Default::default() };
    report.manager = from_manager(&mut report);
    if report.dns.is_empty() {
        report.dns = resolvers(&read("/etc/resolv.conf").unwrap_or_default());
    }
    report
}

/// A small file's contents, trimmed; nothing if it isn't there (an interface can go away
/// between the directory listing and the read).
fn read(path: impl AsRef<Path>) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let text = text.trim().to_string();
    (!text.is_empty()).then_some(text)
}

/// The interfaces themselves: name, MAC, whether they're up, and what sort they are.
fn from_sysfs() -> Vec<Interface> {
    let Ok(dir) = std::fs::read_dir("/sys/class/net") else { return Vec::new() };
    let mut out = Vec::new();
    for entry in dir.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let at = entry.path();
        let state = read(at.join("operstate")).unwrap_or_default();
        // `wireless` is the old name for the directory and `phy80211` the current one; which
        // one a driver puts there doesn't matter, either says this is a radio.
        let wifi = at.join("wireless").exists() || at.join("phy80211").exists();
        out.push(Interface {
            kind: if wifi {
                "wifi"
            } else if name == "lo" {
                "loopback"
            } else if at.join("device").exists() {
                "wired"
            } else {
                "other"
            },
            // Loopback never leaves "unknown": it has no carrier to report.
            up: state == "up" || (name == "lo" && state != "down"),
            mac: read(at.join("address")).filter(|m| m != "00:00:00:00:00:00"),
            name,
            ..Default::default()
        });
    }
    out
}

/// Every address the kernel has on every interface, with its prefix length.
fn addresses() -> BTreeMap<String, Vec<String>> {
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: getifaddrs hands over a list to walk and then free. Nothing from it outlives
    // the walk: each address is formatted into a String of our own before moving on.
    unsafe {
        if libc::getifaddrs(&mut head) != 0 {
            return out;
        }
        let mut at = head;
        while let Some(entry) = at.as_ref() {
            at = entry.ifa_next;
            if entry.ifa_addr.is_null() || entry.ifa_name.is_null() {
                continue;
            }
            let Some(ip) = ip_of(entry.ifa_addr) else { continue };
            // Every interface has a link-local v6 address it made up itself; listing those
            // would bury the addresses that can actually be reached.
            if matches!(ip, IpAddr::V6(v6) if v6.is_unicast_link_local()) {
                continue;
            }
            let name = std::ffi::CStr::from_ptr(entry.ifa_name).to_string_lossy().into_owned();
            let shown = match ip_of(entry.ifa_netmask) {
                Some(mask) => format!("{ip}/{}", prefix(mask)),
                None => ip.to_string(),
            };
            out.entry(name).or_default().push(shown);
        }
        libc::freeifaddrs(head);
    }
    out
}

/// # Safety
/// `sa` must be null or a socket address from the kernel, which is as long as its family says.
unsafe fn ip_of(sa: *const libc::sockaddr) -> Option<IpAddr> {
    if sa.is_null() {
        return None;
    }
    match i32::from((*sa).sa_family) {
        libc::AF_INET => {
            let v4 = &*(sa.cast::<libc::sockaddr_in>());
            Some(IpAddr::V4(Ipv4Addr::from(u32::from_be(v4.sin_addr.s_addr))))
        }
        libc::AF_INET6 => {
            let v6 = &*(sa.cast::<libc::sockaddr_in6>());
            Some(IpAddr::V6(Ipv6Addr::from(v6.sin6_addr.s6_addr)))
        }
        // AF_PACKET, which carries the MAC; that comes from sysfs instead.
        _ => None,
    }
}

/// Netmask to prefix length. Masks are a run of ones, so counting them is the length.
fn prefix(mask: IpAddr) -> u32 {
    match mask {
        IpAddr::V4(v4) => v4.octets().iter().map(|b| b.count_ones()).sum(),
        IpAddr::V6(v6) => v6.octets().iter().map(|b| b.count_ones()).sum(),
    }
}

/// The default route per interface, from `/proc/net/route`: the rows whose destination is
/// 0.0.0.0, keeping the first (lowest metric, as the kernel lists them).
fn gateways(table: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for line in table.lines().skip(1) {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 3 || f[1] != "00000000" {
            continue;
        }
        // Each address is the raw 32 bits as the host holds them, in hex: the little end
        // first, so the bytes come out in address order.
        let Ok(raw) = u32::from_str_radix(f[2], 16) else { continue };
        if raw == 0 {
            continue;
        }
        out.entry(f[0].to_string()).or_insert_with(|| Ipv4Addr::from(raw.to_le_bytes()).to_string());
    }
    out
}

/// `nameserver` lines, in order.
fn resolvers(conf: &str) -> Vec<String> {
    conf.lines()
        .filter_map(|l| l.split_once("nameserver").filter(|(before, _)| before.trim().is_empty()))
        .map(|(_, addr)| addr.trim().to_string())
        .filter(|a| !a.is_empty())
        .collect()
}

/// The network a Wi-Fi interface is joined to, asked of the driver the way `iwgetid` asks:
/// no NetworkManager needed, and it's the SSID the radio is really on rather than the name
/// of a saved profile.
fn ssid(iface: &str) -> Option<String> {
    const SIOCGIWESSID: libc::c_ulong = 0x8B1B;
    const NAME: usize = 16;
    const MAX: usize = 32;
    #[repr(C)]
    struct Point {
        pointer: *mut libc::c_void,
        length: u16,
        /// 0 when the radio is on no network, whatever is left in the buffer.
        flags: u16,
    }
    #[repr(C)]
    struct Request {
        name: [libc::c_char; NAME],
        point: Point,
    }
    let bytes = iface.as_bytes();
    if bytes.len() >= NAME {
        return None;
    }
    let mut buf = [0u8; MAX + 1];
    let mut req = Request {
        name: [0; NAME],
        point: Point { pointer: buf.as_mut_ptr().cast(), length: MAX as u16, flags: 0 },
    };
    for (slot, b) in req.name.iter_mut().zip(bytes) {
        *slot = *b as libc::c_char;
    }
    // SAFETY: a socket of our own for the ioctl, closed again here. The request names an
    // interface short enough for its field and points at `buf`, which outlives the call;
    // the answer is only read if the call succeeded and says it's on a network.
    let len = unsafe {
        let sock = libc::socket(libc::AF_INET, libc::SOCK_DGRAM, 0);
        if sock < 0 {
            return None;
        }
        let ok = libc::ioctl(sock, SIOCGIWESSID, &mut req) == 0;
        libc::close(sock);
        // A wired interface answers "not supported", an idle radio answers with flags 0.
        if !ok || req.point.flags == 0 {
            return None;
        }
        (req.point.length as usize).min(MAX)
    };
    let name = String::from_utf8_lossy(&buf[..len]).trim_end_matches('\0').trim().to_string();
    (!name.is_empty()).then_some(name)
}

/// Fills in what only NetworkManager knows — the DHCP lease, how the address was set, the
/// resolvers it configured — from one `nmcli device show`. False if there's no nmcli here.
fn from_manager(report: &mut Report) -> bool {
    let Ok(out) = Command::new("nmcli").args(["--terse", "device", "show"]).output() else { return false };
    if !out.status.success() {
        return false;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    for device in devices(&text) {
        let Some(name) = device.get("GENERAL.DEVICE") else { continue };
        let Some(i) = report.interfaces.iter_mut().find(|i| &i.name == name) else { continue };
        let lease: BTreeMap<&str, &str> = options(&device);
        let profile = device.get("GENERAL.CONNECTION").filter(|c| *c != "--").and_then(|c| profile_method(c));
        i.method = method(profile.as_deref(), !lease.is_empty());
        if !lease.is_empty() {
            i.dhcp = Some(Dhcp {
                server: lease.get("dhcp_server_identifier").map(|s| s.to_string()),
                lease_seconds: lease.get("dhcp_lease_time").and_then(|s| s.parse().ok()),
                expires: lease.get("expiry").and_then(|s| s.parse().ok()).and_then(expiry),
                address: lease.get("ip_address").map(|s| s.to_string()),
            });
        }
        // The radio's own answer is better than a profile name, but it's a fair fallback.
        if i.kind == "wifi" && i.ssid.is_none() {
            i.ssid = device.get("GENERAL.CONNECTION").filter(|c| *c != "--").cloned();
        }
        for (key, value) in &device {
            let resolver = key.starts_with("IP4.DNS") || key.starts_with("IP6.DNS");
            if resolver && !report.dns.contains(value) {
                report.dns.push(value.clone());
            }
        }
    }
    true
}

/// How a NetworkManager profile sets its IPv4 address (`ipv4.method`: auto, manual, shared...).
fn profile_method(connection: &str) -> Option<String> {
    let out = Command::new("nmcli").args(["--get-values", "ipv4.method", "connection", "show", "id", connection]).output().ok()?;
    let method = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !method.is_empty()).then_some(method)
}

/// How the address was set: the profile says, and a lease is proof of DHCP whatever the
/// profile. No DHCP options alone isn't proof of anything: they can be missing for an
/// address that did come from DHCP.
fn method(profile: Option<&str>, lease: bool) -> Option<&'static str> {
    if lease {
        return Some("DHCP");
    }
    match profile? {
        "auto" => Some("DHCP"),
        "manual" => Some("static"),
        "shared" => Some("shared"),
        _ => None,
    }
}

/// `nmcli --terse device show` prints a `KEY:VALUE` block per device, blank line between.
fn devices(out: &str) -> Vec<BTreeMap<String, String>> {
    let mut all = Vec::new();
    let mut one = BTreeMap::new();
    for line in out.lines() {
        if line.trim().is_empty() {
            if !one.is_empty() {
                all.push(std::mem::take(&mut one));
            }
            continue;
        }
        let f = fields(line);
        if f.len() >= 2 && !f[0].is_empty() {
            // Any `:` in the value arrived escaped, so putting the pieces back is exact.
            one.insert(f[0].clone(), f[1..].join(":").trim().to_string());
        }
    }
    if !one.is_empty() {
        all.push(one);
    }
    all
}

/// The DHCP options out of one device's block: `DHCP4.OPTION[7]:dhcp_lease_time = 3600`
/// becomes `dhcp_lease_time` → `3600`. The dozen `requested_*` options are dropped: they're
/// what the client asked for, not what it was given.
fn options(device: &BTreeMap<String, String>) -> BTreeMap<&str, &str> {
    device
        .iter()
        .filter(|(key, _)| key.starts_with("DHCP4.OPTION") || key.starts_with("DHCP6.OPTION"))
        .filter_map(|(_, value)| value.split_once(" = "))
        .filter(|(name, _)| !name.starts_with("requested_"))
        .map(|(name, value)| (name.trim(), value.trim()))
        .collect()
}

/// A lease's expiry, as seconds since the epoch, written out in UTC like the show's events.
fn expiry(secs: i64) -> Option<String> {
    let at = chrono::DateTime::from_timestamp(secs, 0)?;
    Some(at.format("%Y-%m-%d %H:%M UTC").to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_default_route_for_each_interface() {
        let table = "\
Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT
wlan0\t00000000\t0101A8C0\t0003\t0\t0\t600\t00000000\t0\t0\t0
wlan0\t0001A8C0\t00000000\t0001\t0\t0\t600\t00FFFFFF\t0\t0\t0
eth0\t00000000\t01FEA9FE\t0003\t0\t0\t100\t00000000\t0\t0\t0
";
        let gws = gateways(table);
        assert_eq!(gws.get("wlan0").unwrap(), "192.168.1.1", "the low byte comes first in the file");
        assert_eq!(gws.get("eth0").unwrap(), "254.169.254.1");
        assert_eq!(gws.len(), 2, "only the default route, and not the on-link row with no gateway");
        assert!(gateways("").is_empty() && gateways("Iface\tDestination\n").is_empty());
    }

    #[test]
    fn a_netmask_becomes_a_prefix_length() {
        assert_eq!(prefix("255.255.255.0".parse().unwrap()), 24);
        assert_eq!(prefix("255.255.248.0".parse().unwrap()), 21);
        assert_eq!(prefix("ffff:ffff:ffff:ffff::".parse().unwrap()), 64);
    }

    #[test]
    fn picks_the_resolvers_out_of_resolv_conf() {
        let conf = "# generated\nsearch lan\nnameserver 192.168.1.1\nnameserver fd00::1\n#nameserver 9.9.9.9\n";
        assert_eq!(resolvers(conf), ["192.168.1.1", "fd00::1"], "commented-out lines aren't in use");
        assert!(resolvers("").is_empty());
    }

    #[test]
    fn reads_a_lease_and_an_ssid_out_of_nmcli() {
        // Abridged from `nmcli --terse device show`: two devices, blank line between, and
        // the MAC's colons escaped the way nmcli escapes them.
        let out = "\
GENERAL.DEVICE:wlan0
GENERAL.TYPE:wifi
GENERAL.HWADDR:B8\\:27\\:EB\\:1A\\:2B\\:3C
GENERAL.STATE:100 (connected)
GENERAL.CONNECTION:clubhouse
IP4.ADDRESS[1]:192.168.1.42/24
IP4.GATEWAY:192.168.1.1
IP4.DNS[1]:192.168.1.1
DHCP4.OPTION[1]:dhcp_lease_time = 3600
DHCP4.OPTION[2]:dhcp_server_identifier = 192.168.1.1
DHCP4.OPTION[3]:expiry = 1763250000
DHCP4.OPTION[4]:ip_address = 192.168.1.42
DHCP4.OPTION[5]:requested_broadcast_address = 1

GENERAL.DEVICE:eth0
GENERAL.TYPE:ethernet
GENERAL.STATE:100 (connected)
GENERAL.CONNECTION:wired
IP4.ADDRESS[1]:10.0.0.5/8
IP6.DNS[1]:fd00::1
";
        let mut report = Report {
            interfaces: vec![
                Interface { name: "wlan0".into(), kind: "wifi", ..Default::default() },
                Interface { name: "eth0".into(), kind: "wired", ..Default::default() },
                Interface { name: "usb0".into(), kind: "wired", ..Default::default() },
            ],
            ..Default::default()
        };
        for device in devices(out) {
            let name = device.get("GENERAL.DEVICE").unwrap().clone();
            let i = report.interfaces.iter_mut().find(|i| i.name == name).unwrap();
            let lease = options(&device);
            let profile = if name == "eth0" { Some("manual") } else { Some("auto") };
            i.method = method(profile, !lease.is_empty());
            if name == "wlan0" {
                assert_eq!(device.get("GENERAL.HWADDR").unwrap(), "B8:27:EB:1A:2B:3C", "escaped colons come back");
                assert_eq!(lease.get("dhcp_lease_time"), Some(&"3600"));
                assert_eq!(lease.get("dhcp_server_identifier"), Some(&"192.168.1.1"));
                assert_eq!(expiry(1763250000).unwrap(), "2025-11-15 23:40 UTC");
                assert!(!lease.keys().any(|k| k.starts_with("requested_")), "what it asked for isn't what it got");
            }
        }
        assert_eq!(report.interfaces[0].method, Some("DHCP"));
        assert_eq!(report.interfaces[1].method, Some("static"), "a profile that sets it by hand");
        assert_eq!(report.interfaces[2].method, None, "nmcli doesn't manage this one at all");
        // A DHCP profile whose lease details nmcli doesn't show is still DHCP.
        assert_eq!(method(Some("auto"), false), Some("DHCP"));
        assert_eq!(method(Some("manual"), true), Some("DHCP"), "a lease is proof");
        assert_eq!(method(Some("shared"), false), Some("shared"));
        assert_eq!(method(None, false), None, "no profile: not known, not \"static\"");
    }

    #[test]
    fn describes_this_host_whatever_it_is_running() {
        // No NetworkManager and no Wi-Fi on a build machine, so this checks only what every
        // Linux host has: a loopback interface, named, with 127.0.0.1 on it.
        let report = gather();
        let lo = report.interfaces.iter().find(|i| i.kind == "loopback").expect("a loopback interface");
        assert_eq!(lo.name, "lo");
        assert!(lo.up && lo.addrs.iter().any(|a| a == "127.0.0.1/8"), "{lo:?}");
        assert_eq!(report.interfaces.last().map(|i| i.kind), Some("loopback"), "it sorts last, under what's in use");
        assert!(report.interfaces.iter().all(|i| i.addrs.iter().all(|a| !a.starts_with("fe80"))), "no made-up link-local addresses");
        assert!(cached().interfaces.len() == report.interfaces.len(), "the cache serves the same thing");
    }
}

