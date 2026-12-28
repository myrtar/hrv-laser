//! Scanning: when the channels don't fit in one tuning, the receiver goes round them, a
//! moment on each, until a slide on the wall holds it on one (`RadioState::latch`).
//!
//! `rtl_sdr` can't change frequency once started, so this drives `rtl_tcp` (same package),
//! which can: samples come over a local socket, and tuning commands go back.
//!
//! Also what a scanning Radio slide shows: the frequencies its group's slides name, and
//! which of them to feature.

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use super::{analyzer_for, centre_for, keep_stderr, publish, stopped, wanted, RadioState, SdrConfig, Snapshot, Status, Tuning, Want, RATES, RETUNE};
use crate::show::{Show, ShowStore};
use crate::source::radio::{RadioItem, FREQ_MHZ};
use crate::source::Content;

/// A frequency on a scan list, and what its slide calls it.
#[derive(Clone, Debug, PartialEq)]
pub struct Stop {
    pub hz: u64,
    pub name: String,
}

/// The frequencies a group's enabled slides name, in order: its Radio items' channels, and
/// any written in its text ("Fox 2 147.445", "Simplex 146.580 MHz").
pub fn stops(show: &Show, group: &str) -> Vec<Stop> {
    let mut out: Vec<Stop> = Vec::new();
    for item in show.group(group).iter().flat_map(|g| &g.items).filter(|i| i.enabled) {
        let stop = match &item.content {
            Content::Radio(r) if r.scan.is_none() => Some(Stop { hz: r.hz(), name: r.clone().sanitized().name }),
            Content::Text { text, .. } | Content::Marquee { text, .. } => written(text),
            _ => None,
        };
        if let Some(s) = stop.filter(|s| s.hz > 0 && out.iter().all(|o| o.hz != s.hz)) {
            out.push(s);
        }
    }
    out
}

/// The longest title a slide's text gives a channel.
const TITLE_MAX: usize = 28;

/// The first frequency written in a slide's text, in MHz with a decimal point ("446.0",
/// "146.520MHz"); not a tone ("PL 136.5"). The rest of its line, or else of the text,
/// names it.
fn written(text: &str) -> Option<Stop> {
    let is_tone = |w: Option<&&str>| w.is_some_and(|w| ["PL", "CTCSS", "TONE", "TSQ"].contains(&w.trim_end_matches(':').to_uppercase().as_str()));
    let freq = |w: &str| {
        // (A tone may be stuck to its label, "PL136.5": to one place, it has to start the word.)
        let digits = w.trim_matches(|c: char| !c.is_ascii_digit());
        let places = digits.split_once('.').map_or(0, |(_, p)| p.len());
        let mhz: f64 = digits.parse().ok()?;
        let whole = w.trim_start_matches('(').starts_with(|c: char| c.is_ascii_digit());
        ((places >= 2 || places == 1 && whole) && FREQ_MHZ.contains(&mhz)).then_some(mhz)
    };
    let find = |l: &str| {
        let words: Vec<&str> = l.split_whitespace().collect();
        (0..words.len()).find_map(|i| Some((i, freq(words[i]).filter(|_| i == 0 || !is_tone(words.get(i - 1)))?)))
    };
    let (line, (at, mhz)) = text.lines().enumerate().find_map(|(n, l)| Some((n, find(l)?)))?;
    let name = |whole: bool| -> String {
        let lines = text.lines().enumerate().filter(|(n, _)| whole || *n == line);
        let words = lines.flat_map(|(n, l)| l.split_whitespace().enumerate().filter(move |(i, _)| (n, *i) != (line, at)).map(|(_, w)| w));
        let words = words.map(|w| w.trim_matches([':', ',', '-', '|', '(', ')'])).filter(|w| !w.is_empty() && !w.eq_ignore_ascii_case("mhz"));
        words.collect::<Vec<_>>().join(" ").to_uppercase()
    };
    let mut name = [name(false), name(true)].into_iter().find(|n| !n.is_empty()).unwrap_or_default();
    name.retain(|c| c.is_ascii_graphic() || c == ' ');
    name.truncate(TITLE_MAX);
    let hz = RadioItem { freq_mhz: mhz, ..Default::default() }.sanitized().hz();
    Some(Stop { hz, name: name.trim().into() })
}

/// How many of the last channels featured sit out the next choice.
pub const SIT_OUT: usize = 3;

/// The channel to feature: the strongest over the noise that wasn't one of the last
/// `SIT_OUT` featured (`recent`, latest last). With too few channels for that, the ones
/// featured longest ago come back first. None until one has been measured.
pub fn strongest<'a>(snap: &Snapshot, stops: &'a [Stop], recent: &VecDeque<u64>) -> Option<&'a Stop> {
    let heard: Vec<(&Stop, f32)> = stops.iter().filter_map(|s| Some((s, snap.channel(s.hz).filter(|c| c.measured)?.strength()))).collect();
    let mut out: Vec<u64> = Vec::new();
    for hz in recent.iter().rev().take(SIT_OUT) {
        if heard.iter().any(|(s, _)| s.hz == *hz) && !out.contains(hz) && out.len() + 1 < heard.len() {
            out.push(*hz);
        }
    }
    heard.into_iter().filter(|(s, _)| !out.contains(&s.hz)).max_by(|a, b| a.1.total_cmp(&b.1)).map(|(s, _)| s)
}

/// The sample rate to scan at: the faster it is, the sooner samples from before a retune
/// are out of `rtl_tcp`'s (fixed-size) buffers.
fn scan_rate(max_rate: u32) -> u32 {
    if max_rate >= RATES[1] { RATES[1] } else { RATES[0] }
}

/// As few tunings as it takes to hear every channel, low to high.
pub fn tunings(wants: &[Want], max_rate: u32) -> Vec<Tuning> {
    let rate = scan_rate(max_rate);
    let mut hz: Vec<u64> = wants.iter().map(|w| w.hz).collect();
    hz.sort_unstable();
    let mut out: Vec<Tuning> = Vec::new();
    for f in hz {
        if let Some(t) = out.last_mut() {
            let with: Vec<u64> = t.channels.iter().copied().chain([f]).collect();
            if let Some(centre) = centre_for(&with, rate) {
                (t.centre_hz, t.channels) = (centre, with);
                continue;
            }
        }
        if let Some(centre) = centre_for(&[f], rate) {
            out.push(Tuning { centre_hz: centre, rate, channels: vec![f], left_out: Vec::new() });
        }
    }
    out
}

/// Listened to at each stop, once the samples are fresh.
const DWELL: Duration = Duration::from_millis(300);
/// `rtl_tcp` hands over samples in blocks this big: after a retune, the one being filled
/// and the one behind it may hold the last frequency's.
const BLOCK: usize = 16 * 16_384;
const STALE: usize = 2 * BLOCK;
/// No samples for this long: the dongle's gone.
const SILENCE: Duration = Duration::from_secs(4);
/// How long `rtl_tcp` gets to open the dongle and its socket.
const OPENING: Duration = Duration::from_secs(8);

/// Runs `rtl_tcp` and goes round the tunings until it stops or the channels change. The
/// reason it ended.
pub(super) fn scan(cfg: &SdrConfig, store: &ShowStore, state: &RadioState, wants: &[Want], tunings: &[Tuning]) -> String {
    let Some(first) = tunings.first() else { return "nothing to tune".into() };
    // A free port, so nothing else's rtl_tcp is in the way.
    let port = match TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).and_then(|l| l.local_addr()) {
        Ok(a) => a.port(),
        Err(e) => return format!("no local port: {e}"),
    };
    let mut cmd = Command::new(&cfg.scan_program);
    cmd.args(["-a", "127.0.0.1", "-p", &port.to_string(), "-d", &cfg.device, "-f", &first.centre_hz.to_string(), "-s", &first.rate.to_string()]);
    cmd.args(["-g", &cfg.gain.map_or("0".into(), |g| format!("{g:.1}")), "-P", &cfg.ppm.to_string()]);
    // Left alone it would go on listening, holding the dongle, after the show is gone.
    #[cfg(target_os = "linux")]
    unsafe {
        use std::os::unix::process::CommandExt;
        cmd.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            Ok(())
        });
    }
    let mut child = match cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn() {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return format!("{} not installed (scripts/sdr-setup.sh)", cfg.scan_program),
        Err(e) => return format!("can't run {}: {e}", cfg.scan_program),
    };
    let errors = keep_stderr(&mut child);
    eprintln!(
        "radio: scanning {} at {} k samples/s",
        tunings.iter().map(|t| t.channels.iter().map(|h| format!("{:.4}", *h as f64 / 1e6)).collect::<Vec<_>>().join("+")).collect::<Vec<_>>().join(", "),
        first.rate / 1000,
    );
    let reason = match connect(&mut child, port) {
        Some(stream) => go_round(stream, store, state, wants, tunings).unwrap_or_else(|| stopped(&errors)),
        None => stopped(&errors),
    };
    let _ = child.kill();
    let _ = child.wait();
    reason
}

/// The socket, once `rtl_tcp` is listening. None if it gives up first.
fn connect(child: &mut Child, port: u16) -> Option<TcpStream> {
    let (at, until) = (SocketAddr::from((Ipv4Addr::LOCALHOST, port)), Instant::now() + OPENING);
    while Instant::now() < until {
        if let Ok(s) = TcpStream::connect_timeout(&at, Duration::from_secs(1)) {
            return Some(s);
        }
        if !matches!(child.try_wait(), Ok(None)) {
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    None
}

/// `rtl_tcp`'s command to change frequency.
fn tune(stream: &mut TcpStream, hz: u64) -> std::io::Result<()> {
    let mut cmd = [1u8; 5];
    cmd[1..].copy_from_slice(&(hz as u32).to_be_bytes());
    stream.write_all(&cmd)
}

/// Why it ended, or None when the tool closed the socket (its own words say why).
fn go_round(mut stream: TcpStream, store: &ShowStore, state: &RadioState, wants: &[Want], tunings: &[Tuning]) -> Option<String> {
    let _ = stream.set_read_timeout(Some(SILENCE));
    let _ = stream.set_nodelay(true);
    let failed = |e: std::io::Error| match e.kind() {
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => Some("no samples from the dongle".to_string()),
        _ => None,
    };
    // Its greeting: "RTL0", the tuner and its number of gains.
    if let Err(e) = stream.read_exact(&mut [0u8; 12]) {
        return failed(e);
    }
    let revision = store.revision();
    let mut buf = vec![0u8; 16 * 1024];
    let mut last_spectrum = Instant::now();
    let with = |hz: u64| tunings.iter().position(|t| t.channels.contains(&hz));
    let mut at = 0;
    loop {
        // Held on a channel: its audio too, if anything wants it.
        let held = state.latched().and_then(with);
        at = held.unwrap_or(at);
        let tuning = &tunings[at];
        if let Err(e) = tune(&mut stream, tuning.centre_hz) {
            return failed(e);
        }
        let mut analyzer = analyzer_for(tuning, wants, held.is_some());
        state.update(|s| {
            s.tuning = Some(tuning.clone());
            s.spectrum.clear();
            s.channels.iter_mut().filter(|c| tuning.channels.contains(&c.hz)).for_each(|c| c.keying.clear());
        });
        let enough = STALE + (DWELL.as_secs_f32() * tuning.rate as f32) as usize * 2;
        let mut got = 0;
        loop {
            let n = match stream.read(&mut buf) {
                Ok(0) => return None,
                Ok(n) => n,
                Err(e) => return failed(e),
            };
            // Whole I/Q pairs are dropped: STALE is even.
            let fresh = &buf[STALE.saturating_sub(got).min(n)..n];
            got += n;
            if analyzer.feed(fresh) > 0 {
                publish(state, &mut analyzer, tuning, &mut last_spectrum);
                state.set_status(Status::Running);
            }
            if store.revision() != revision && wanted(store) != wants {
                return Some(RETUNE.into());
            }
            match (state.latched().and_then(with), held) {
                (Some(a), Some(b)) if a == b => continue, // still held here
                (Some(_), _) => break,                    // wanted elsewhere, or here with audio
                (None, _) if got < enough => continue,
                (None, _) => {}
            }
            // Someone's just come on a channel that may break in: stay to see if they last.
            let snap = state.snapshot();
            let listening = tuning.channels.iter().any(|hz| {
                let linger = wants.iter().find(|w| w.hz == *hz).map_or(Duration::ZERO, |w| w.linger);
                snap.channel(*hz).is_some_and(|c| c.open && c.open_since.is_some_and(|t| t.elapsed() < linger))
            });
            if !listening {
                at = (at + 1) % tunings.len();
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sdr::ChannelState;
    use crate::show::{Group, Item};
    use std::sync::Arc;

    fn item(id: &str, content: Content) -> Item {
        serde_json::from_value(serde_json::json!({ "id": id, "content": content })).unwrap()
    }

    fn frequencies() -> Show {
        let mut items: Vec<Item> = ["Simplex 146.580 MHz", "Fox 2\n147.445", "Rptr 446.275\nPL 136.50 -5", "APRS: 144.39 MHz", "Net at 7.30 tonight", "Fox 2 again 147.445"]
            .iter()
            .enumerate()
            .map(|(i, t)| item(&format!("t{i}"), Content::text(*t)))
            .collect();
        items.push(item("r", Content::Radio(RadioItem { name: "Fox 1".into(), freq_mhz: 147.42, ..Default::default() })));
        items.push(item("s", Content::Radio(RadioItem { scan: Some("f".into()), ..Default::default() })));
        items.push(Item { enabled: false, ..item("off", Content::text("Off 146.400")) });
        Show { groups: vec![Group { id: "f".into(), name: "F".into(), shuffle: false, items }], ..Default::default() }
    }

    #[test]
    fn a_groups_slides_make_the_scan_list() {
        let list: Vec<(u64, String)> = stops(&frequencies(), "f").into_iter().map(|s| (s.hz / 1000, s.name)).collect();
        let want = [(146_580, "SIMPLEX"), (147_445, "FOX 2"), (446_275, "RPTR"), (144_390, "APRS"), (147_420, "FOX 1")];
        assert_eq!(list, want.map(|(k, n)| (k, n.to_string())));
        assert!(stops(&frequencies(), "gone").is_empty());
    }

    #[test]
    fn calling_channels_read_however_they_are_written() {
        let read = |t: &str| written(t).map(|s| (s.hz / 1000, s.name));
        for (text, khz, name) in [
            ("2m Calling 146.52", 146_520, "2M CALLING"),
            ("70cm calling: 446.0 MHz", 446_000, "70CM CALLING"),
            ("1.25M CALLING\n223.5", 223_500, "1.25M CALLING"),
            ("6m FM calling (52.525)", 52_525, "6M FM CALLING"),
            ("10m 29.6MHz", 29_600, "10M"),
            ("23cm 1294.500", 1_294_500, "23CM"),
            ("National Simplex Calling 146.520", 146_520, "NATIONAL SIMPLEX CALLING"),
            ("Rptr PL 136.5 446.275 -5", 446_275, "RPTR PL 136.5 5"),
            ("146.520", 146_520, ""),
        ] {
            assert_eq!(read(text), Some((khz, name.to_string())), "{text}");
        }
        for text in ["PL 136.5", "PL136.5", "Tone: 100.0", "Starts 7.30", "DMR TG4001"] {
            assert_eq!(read(text), None, "{text}");
        }
    }

    fn heard(levels: &[(u64, f32)]) -> Snapshot {
        Snapshot { status: Status::Running, channels: levels.iter().map(|&(hz, db)| ChannelState { hz, steady: db - 60.0, floor: -60.0, measured: true, ..Default::default() }).collect(), ..Default::default() }
    }

    #[test]
    fn the_strongest_channel_not_featured_in_the_last_three_goes_next() {
        let list: Vec<Stop> = (1..=5).map(|hz| Stop { hz, name: String::new() }).collect();
        let snap = heard(&[(1, 5.0), (2, 40.0), (3, 30.0), (4, 20.0), (5, 1.0)]);
        let mut recent = VecDeque::new();
        let mut shown = Vec::new();
        for _ in 0..9 {
            let hz = strongest(&snap, &list, &recent).unwrap().hz;
            shown.push(hz);
            recent.push_back(hz);
        }
        assert_eq!(shown, [2, 3, 4, 1, 2, 3, 4, 1, 2], "back as soon as three others have been on");
        // Two channels: they alternate. One: it's always that one.
        let two = &list[1..3];
        assert_eq!(strongest(&snap, two, &VecDeque::from([2, 3, 2])).unwrap().hz, 3);
        assert_eq!(strongest(&snap, &list[..1], &VecDeque::from([1, 1, 1])).unwrap().hz, 1);
        assert!(strongest(&Snapshot::default(), &list, &recent).is_none(), "nothing measured yet");
    }

    fn want(hz: u64) -> Want {
        Want { hz, open_db: 10.0, audio: false, linger: Duration::ZERO }
    }

    #[test]
    fn channels_are_heard_in_as_few_tunings_as_it_takes() {
        let wants: Vec<Want> = [447_800_000, 146_580_000, 147_420_000, 146_520_000, 147_445_000, 146_565_000].map(want).into();
        let t = tunings(&wants, 1_024_000);
        let groups: Vec<&[u64]> = t.iter().map(|t| &t.channels[..]).collect();
        assert_eq!(groups, [&[146_520_000, 146_565_000, 146_580_000][..], &[147_420_000, 147_445_000], &[447_800_000]]);
        assert!(tunings(&wants, 250_000).iter().all(|t| t.rate == 250_000));
    }

    /// Plays `rtl_tcp` with stations always on the air at `on` (Hz, amplitude), a tuning's
    /// samples following its command by a block, as the real one's do.
    fn fake_receiver(on: Vec<(u64, f32)>, rate: u32) -> TcpStream {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut out, _) = listener.accept().unwrap();
        let mut commands = out.try_clone().unwrap();
        let tuned = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let t = tuned.clone();
        std::thread::spawn(move || {
            let mut c = [0u8; 5];
            while commands.read_exact(&mut c).is_ok() {
                t.store(u32::from_be_bytes([c[1], c[2], c[3], c[4]]), std::sync::atomic::Ordering::Relaxed);
            }
        });
        std::thread::spawn(move || {
            let _ = out.write_all(b"RTL0\0\0\0\x05\0\0\0\x1d");
            let (mut seed, mut n) = (1u32, 0u64);
            loop {
                let centre = tuned.load(std::sync::atomic::Ordering::Relaxed) as f64;
                let started = Instant::now();
                let near: Vec<(f64, f32)> = on.iter().map(|&(hz, a)| ((hz as f64 - centre) / rate as f64, a)).filter(|(f, _)| f.abs() < 0.5).collect();
                let mut block = Vec::with_capacity(BLOCK);
                for _ in 0..BLOCK / 2 {
                    n += 1;
                    let (mut re, mut im) = (0.0f32, 0.0f32);
                    for (f, a) in &near {
                        let p = ((f * n as f64).fract() * std::f64::consts::TAU) as f32;
                        (re, im) = (re + a * p.cos(), im + a * p.sin());
                    }
                    let mut noise = || {
                        seed ^= seed << 13;
                        seed ^= seed >> 17;
                        seed ^= seed << 5;
                        ((seed >> 8) as f32 / (1 << 24) as f32 - 0.5) * 0.05
                    };
                    block.extend([re + noise(), im + noise()].map(|v| (v * 127.5 + 127.5).round().clamp(0.0, 255.0) as u8));
                }
                std::thread::sleep(Duration::from_secs_f32(BLOCK as f32 / 2.0 / rate as f32).saturating_sub(started.elapsed()));
                if out.write_all(&block).is_err() {
                    return;
                }
            }
        });
        client
    }

    #[test]
    fn it_goes_round_every_tuning_and_stops_where_a_slide_holds_it() {
        let dir = std::env::temp_dir().join(format!("hrv-scan-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = ShowStore::open(&dir).unwrap();
        let radio = |id: &str, mhz: f64| item(id, Content::Radio(RadioItem { freq_mhz: mhz, ..Default::default() }));
        store.update(|s| { *s = Show { items: vec![radio("a", 146.52), radio("b", 147.42), radio("c", 447.8)], ..Default::default() }; Ok(()) }).unwrap();
        let wants = wanted(&store);
        let t = tunings(&wants, 1_024_000);
        assert_eq!(t.len(), 3);
        let state = RadioState::standalone();
        state.watch(&wants);
        // Both on the air before it ever tunes there, as a beacon would be.
        let stream = fake_receiver(vec![(147_420_000, 0.3), (447_800_000, 0.03)], t[0].rate);
        let (st, sh, w, tu) = (state.clone(), store.clone(), wants.clone(), t.clone());
        let scan = std::thread::spawn(move || go_round(stream, &sh, &st, &w, &tu));
        let until = |what: &str, ok: &dyn Fn(&Snapshot) -> bool| {
            let end = Instant::now() + Duration::from_secs(30);
            while !ok(&state.snapshot()) {
                assert!(Instant::now() < end, "{what}: {:?}", state.snapshot().channels);
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        until("every channel measured", &|s| s.channels.iter().all(|c| c.measured));
        let s = state.snapshot();
        let strength = |hz: u64| s.channel(hz).unwrap().strength();
        assert!(strength(147_420_000) > strength(447_800_000) + 10.0 && strength(447_800_000) > strength(146_520_000) + 10.0, "{:?}", s.channels);
        assert!(s.channel(147_420_000).unwrap().open && !s.channel(146_520_000).unwrap().open);
        // Coming back to a station still on isn't a new transmission.
        let since = s.channel(147_420_000).unwrap().open_since;
        until("elsewhere", &|s| !s.hears(147_420_000));
        until("back", &|s| s.hears(147_420_000));
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(state.snapshot().channel(147_420_000).unwrap().open_since, since);
        // Held by a slide: it goes there and stays.
        let hold = Instant::now();
        let mut there = false;
        while hold.elapsed() < Duration::from_millis(3000) {
            state.latch(447_800_000);
            let here = state.snapshot().hears(447_800_000);
            assert!(here || !there, "left while held");
            there |= here && hold.elapsed() > Duration::from_millis(1000);
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(there);
        until("scanning again once let go", &|s| !s.hears(447_800_000));
        // The channels change: it ends, to start over with the new ones.
        store.update(|s| { s.items.pop(); Ok(()) }).unwrap();
        assert_eq!(scan.join().unwrap().as_deref(), Some(RETUNE));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
