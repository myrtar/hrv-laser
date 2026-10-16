//! Helios laser DAC (USB, VID 1209 PID E500): 12-bit X/Y and 8-bit R, G, B, I on an ILDA
//! connector, so the laser's on/off travels in the same stream as the mirror positions.
//!
//! The device plays whole frames, one queued while the previous plays. The output thread's
//! steady stream is cut into short frames here, each sent once the device reports it's
//! ready for another; that wait is what paces the output, as a sound card's full buffer does.
//! Each frame plays once (the SDK's default): if the next doesn't arrive in time, because
//! the program hung or the Pi crashed, the laser goes off rather than a fragment looping.
//!
//! Protocol, as in the official SDK (github.com/Grix/helios_dac, sdk/cpp/HeliosDac.cpp):
//! frames on bulk endpoint 0x02 as 7 bytes a point (X and Y packed into 3 bytes, then R, G,
//! B, I) followed by the rate, point count and flags; two-byte commands on interrupt
//! endpoint 0x06, replies on 0x83. The USB Helios is 12-bit X/Y and 8-bit colour at the
//! wire whatever the SDK call (its 16-bit calls are for the network models), so that's
//! all there is to use. Command 0xDE erases the firmware; nothing here ever sends it.

use std::time::{Duration, Instant};

use anyhow::{bail, Result};
use serde::Deserialize;

use super::{Dac, DacPoint, Pacer};

pub const VENDOR_ID: u16 = 0x1209;
pub const PRODUCT_ID: u16 = 0xE500;
/// Most points the device takes in one frame.
pub const MAX_POINTS: usize = 0xFFF;
pub const RATE_RANGE: std::ops::RangeInclusive<u32> = 7..=0xFFFF;

const CMD_STOP: u8 = 0x01;
const CMD_SHUTTER: u8 = 0x02;
pub(crate) const CMD_STATUS: u8 = 0x03;
pub(crate) const CMD_FIRMWARE: u8 = 0x04;
pub(crate) const CMD_NAME: u8 = 0x05;
/// Tells the device which host software version it's talking to.
pub(crate) const CMD_SDK_VERSION: u8 = 0x07;

/// The host version to announce, if any, for a given firmware. Firmware 5 (the last
/// official release, 2017) takes any version above 4 as "push a status message after every
/// frame, unasked": those collide with the answers to our own status questions on its one
/// reply channel (it gives up on a busy channel after one try), the ready checks go astray
/// and it ends up refusing frames until reopened. Firmware 6 dropped the pushing, and
/// later versions only store the number. So: 4 for firmware 5 and older, which also turns
/// the pushing off if an earlier run (or the SDK, which sends 12) switched it on; nothing
/// for later ones. Unknown firmware gets 4 too, which the later ones ignore.
pub(crate) fn sdk_version_to_announce(firmware: u32) -> Option<u8> {
    (firmware <= 5).then_some(4)
}
/// Play the frame once instead of looping it until the next arrives.
const FLAG_SINGLE: u8 = 1 << 1;
/// The device's firmware mis-receives a frame that's an exact multiple of the 64-byte USB
/// packet (45 points, 109, ...). The SDK drops a point; this repeats the last one instead.
const PACKET: usize = 64;
/// Failed status checks in a row before trying a reset: on the Pi, firmware 5 sometimes
/// stops taking commands at all (they time out), and only a reset of its interface helps.
const ERRORS_BEFORE_RESET: u32 = 2;
/// Failed status checks in a row, after a reset, before the device counts as gone.
const STATUS_ERRORS: u32 = 10;
/// How long before it's due to be ready to start asking. It's ready when the frame now
/// playing ends, one frame after it last said so; asking only then keeps the USB traffic
/// to a check or two a frame (it was 3 to 5 back to back).
const ASK_EARLY: Duration = Duration::from_millis(2);

/// Which colour channels carry the laser drive. A single-colour TTL module on any one of
/// them works with the default (all four).
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    Red,
    Green,
    Blue,
    Intensity,
}

/// `[helios]` in the config, used when `output.backend = "helios"`.
#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HeliosConfig {
    /// Points per frame sent to the device. Smaller = changes reach the mirrors sooner;
    /// larger = fewer USB round trips. 500 at 20K pps is 25 ms.
    pub frame_points: usize,
    pub channels: Vec<Channel>,
    /// Which Helios, by the name it reports (`hrv-laser helios` lists them); empty = the first.
    pub name: String,
}

impl Default for HeliosConfig {
    fn default() -> Self {
        Self {
            frame_points: 500,
            channels: vec![Channel::Red, Channel::Green, Channel::Blue, Channel::Intensity],
            name: String::new(),
        }
    }
}

impl HeliosConfig {
    pub fn validate(&self, pps: u32) -> Result<()> {
        if !RATE_RANGE.contains(&pps) {
            bail!("the Helios runs at {} to {} pps, not {pps}", RATE_RANGE.start(), RATE_RANGE.end());
        }
        if !(16..=MAX_POINTS).contains(&self.frame_points) {
            bail!("helios.frame_points must be 16 to {MAX_POINTS}");
        }
        if self.channels.is_empty() {
            bail!("helios.channels is empty: the laser would never come on");
        }
        Ok(())
    }
}

/// What the device itself says it is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Info {
    pub name: String,
    pub firmware: u32,
    /// Where it is on USB ("bus 1 address 3"). The address changes when the device
    /// restarts (or is replugged) and is detected again.
    pub place: String,
}

/// The device as the DAC sees it, so the logic here can be tested without one.
pub trait Link: Send {
    /// True when it can take another frame.
    fn ready(&mut self) -> Result<bool>;
    fn send_frame(&mut self, frame: &[u8]) -> Result<()>;
    fn command(&mut self, cmd: u8, value: u8) -> Result<()>;
    /// Gets a device that's stopped answering going again without letting go of it.
    fn reset(&mut self) -> Result<()>;
}

/// Opens the device (again, after a disconnect).
pub type Opener = Box<dyn FnMut() -> Result<(Box<dyn Link>, Info)> + Send>;

/// One frame as the device wants it: 7 bytes a point, then rate, count and flags (play
/// after the current frame, once).
pub fn encode(points: &[DacPoint], pps: u32, channels: &[Channel], out: &mut Vec<u8>) {
    out.clear();
    let mut put = |p: &DacPoint| {
        let (x, y) = (p.x.min(0xFFF), p.y.min(0xFFF));
        let level = (p.i.min(0xFFF) >> 4) as u8;
        let on = |c| if channels.contains(&c) { level } else { 0 };
        out.extend_from_slice(&[
            (x >> 4) as u8,
            (((x & 0x0F) << 4) | (y >> 8)) as u8,
            (y & 0xFF) as u8,
            on(Channel::Red),
            on(Channel::Green),
            on(Channel::Blue),
            on(Channel::Intensity),
        ]);
    };
    points.iter().for_each(&mut put);
    let mut n = points.len();
    if (n * 7 + 5) % PACKET == 0 {
        if let Some(last) = points.last() {
            put(last);
            n += 1;
        }
    }
    let pps = pps.clamp(*RATE_RANGE.start(), *RATE_RANGE.end()) as u16;
    out.extend_from_slice(&[pps as u8, (pps >> 8) as u8, n as u8, (n >> 8) as u8, FLAG_SINGLE]);
}

/// How long to wait for the device to take a frame before treating it as gone: two
/// frames' worth of playing time, plus slack.
fn ready_timeout(points: usize, pps: u32) -> Duration {
    Duration::from_secs_f64(2.0 * points as f64 / pps as f64) + Duration::from_millis(200)
}

pub struct HeliosDac {
    open: Opener,
    link: Option<Box<dyn Link>>,
    info: Info,
    pps: u32,
    frame_points: usize,
    channels: Vec<Channel>,
    pending: Vec<DacPoint>,
    bytes: Vec<u8>,
    /// Keeps time while the device is missing, so the show runs on and the scope stays live.
    pacer: Pacer,
    retry_at: Instant,
    /// When the last frame went out, for the log when one doesn't.
    last_sent: Option<Instant>,
    /// When to start asking whether it's ready for the next frame.
    next_ask: Option<Instant>,
    pub frames_sent: u64,
    /// Times it stopped answering and a reset got it going again.
    pub resets: u64,
    pub reconnects: u64,
}

impl HeliosDac {
    /// Opens it now: a missing Helios at startup is an error (wrong config, not plugged in),
    /// while one that drops out later is reconnected.
    pub fn new(mut open: Opener, cfg: &HeliosConfig, pps: u32) -> Result<Self> {
        cfg.validate(pps)?;
        let (mut link, info) = open()?;
        link.command(CMD_SHUTTER, 1)?;
        Ok(Self {
            open,
            link: Some(link),
            info,
            pps,
            frame_points: cfg.frame_points,
            channels: cfg.channels.clone(),
            pending: Vec::with_capacity(cfg.frame_points * 2),
            bytes: Vec::with_capacity(cfg.frame_points * 7 + 16),
            pacer: Pacer::new(pps),
            retry_at: Instant::now(),
            last_sent: None,
            next_ask: None,
            frames_sent: 0,
            resets: 0,
            reconnects: 0,
        })
    }

    pub fn info(&self) -> &Info {
        &self.info
    }

    /// Sends `points` as one frame once the device has room; drops them (in real time) if
    /// it's unplugged, trying to reconnect every second.
    fn send(&mut self, points: &[DacPoint]) {
        if self.link.is_none() && Instant::now() >= self.retry_at {
            self.retry_at = Instant::now() + Duration::from_secs(1);
            let t = Instant::now();
            match (self.open)() {
                Ok((mut link, info)) => {
                    if link.command(CMD_SHUTTER, 1).is_ok() {
                        let restarted = if info.place != self.info.place {
                            format!("; it had restarted or been replugged (USB {} before, {} now)", self.info.place, info.place)
                        } else {
                            String::from("; same USB address, so it didn't restart")
                        };
                        eprintln!("helios: reconnected ({}, firmware {}) in {} ms{restarted}", info.name, info.firmware, t.elapsed().as_millis());
                        self.info = info;
                        self.link = Some(link);
                        self.reconnects += 1;
                    }
                }
                Err(e) => eprintln!("helios: still missing: {e:#}"),
            }
        }
        let Some(link) = self.link.as_mut() else {
            self.pacer.wait_points(points.len());
            return;
        };
        encode(points, self.pps, &self.channels, &mut self.bytes);
        if let Some(at) = self.next_ask.take() {
            super::sleep_until(at);
        }
        let start = Instant::now();
        let since_last = self.last_sent.map_or(String::from("none sent yet"), |t| format!("{} ms since the last frame", t.elapsed().as_millis()));
        // For the log: what the device said while we waited.
        let (mut busy, mut failed, mut last_error) = (0u32, 0u32, None);
        let mut reset: Option<(Duration, String)> = None;
        let mut ready_at = start;
        let sent = loop {
            let deadline = Instant::now() + ready_timeout(points.len(), self.pps);
            let limit = if reset.is_some() { STATUS_ERRORS } else { ERRORS_BEFORE_RESET };
            let waited = (|| {
                let mut errors = 0;
                loop {
                    match link.ready() {
                        Ok(true) => return Ok(()),
                        Ok(false) => {
                            busy += 1;
                            errors = 0;
                        }
                        Err(e) => {
                            failed += 1;
                            errors += 1;
                            if errors >= limit {
                                return Err(e);
                            }
                            last_error = Some(format!("{e:#}"));
                        }
                    }
                    if Instant::now() > deadline {
                        bail!("not ready for a new frame in time");
                    }
                    std::thread::sleep(Duration::from_micros(250));
                }
            })();
            match waited {
                Ok(()) => {
                    ready_at = Instant::now();
                    break link.send_frame(&self.bytes);
                }
                // Stuck: reset it in place once, which is much quicker than reopening it.
                Err(e) if reset.is_none() => {
                    let t = Instant::now();
                    let why = format!("{e:#} after {} ms ({busy} busy answers, {failed} failed checks)", start.elapsed().as_millis());
                    match link.reset() {
                        Ok(()) => reset = Some((t.elapsed(), why)),
                        Err(r) => break Err(e.context(format!("resetting it failed too: {r:#}"))),
                    }
                }
                Err(e) => break Err(e),
            }
        };
        match sent {
            Ok(()) => {
                self.frames_sent += 1;
                self.last_sent = Some(Instant::now());
                // It frees up again when the frame that just started playing ends.
                let frame = Duration::from_secs_f64(points.len() as f64 / self.pps as f64);
                self.next_ask = Some(ready_at + frame.saturating_sub(ASK_EARLY));
                if let Some((took, why)) = reset {
                    self.resets += 1;
                    eprintln!("helios: {why}; reset its USB interface, back in {} ms", took.as_millis());
                }
                // Stay in step with the device's clock, so a reconnect doesn't burst.
                self.pacer = Pacer::new(self.pps);
            }
            Err(e) => {
                self.next_ask = None;
                let reset = reset.map_or(String::new(), |(took, _)| format!(", a reset of its USB interface ({} ms) didn't help", took.as_millis()));
                eprintln!(
                    "helios: {e:#} after {} ms ({busy} busy answers, {failed} failed checks{}{reset}; {since_last}, {} frames sent); reconnecting",
                    start.elapsed().as_millis(),
                    last_error.map_or(String::new(), |e| format!(", last: {e}")),
                    self.frames_sent,
                );
                // Letting go of a stuck device can itself take a while; say so if it does.
                let t = Instant::now();
                self.link = None;
                let closing = t.elapsed();
                if closing > Duration::from_millis(100) {
                    eprintln!("helios: letting go of it took {} ms", closing.as_millis());
                }
                self.retry_at = Instant::now() + Duration::from_millis(250);
                self.pacer = Pacer::new(self.pps);
                self.pacer.wait_points(points.len());
            }
        }
    }
}

impl Dac for HeliosDac {
    fn name(&self) -> &str {
        "helios"
    }

    fn bits(&self) -> u8 {
        12
    }

    fn write(&mut self, points: &[DacPoint]) -> Result<()> {
        self.pending.extend_from_slice(points);
        while self.pending.len() >= self.frame_points {
            let frame: Vec<DacPoint> = self.pending.drain(..self.frame_points).collect();
            self.send(&frame);
        }
        Ok(())
    }

    fn connected(&self) -> bool {
        self.link.is_some()
    }

    /// Dropouts it came back from: resets and reconnects.
    fn reconnects(&self) -> u64 {
        self.reconnects + self.resets
    }

    /// About one frame playing and one queued behind it.
    fn latency(&self) -> Duration {
        Duration::from_secs_f64(2.0 * self.frame_points as f64 / self.pps as f64)
    }

    /// Plays what's left (the output thread's last points park the beam blanked at
    /// centre), then stops the device and closes its shutter.
    fn shutdown(&mut self) -> Result<()> {
        let rest = std::mem::take(&mut self.pending);
        if !rest.is_empty() {
            self.send(&rest);
        }
        let playing = self.latency();
        if let Some(link) = self.link.as_mut() {
            // Let the parked frame start before stopping, so the mirrors end at centre.
            std::thread::sleep(playing);
            link.command(CMD_STOP, 0)?;
            link.command(CMD_SHUTTER, 0)?;
        }
        eprintln!("helios: {} frames sent, {} resets, {} reconnects", self.frames_sent, self.resets, self.reconnects);
        Ok(())
    }
}

#[cfg(feature = "helios")]
pub use usb::{list, opener};

#[cfg(feature = "helios")]
mod usb {
    use std::time::Duration;

    use anyhow::{anyhow, bail, Context, Result};
    use nusb::transfer::{Buffer, Bulk, In, Interrupt, Out};
    use nusb::{Endpoint, MaybeFuture};

    use super::{sdk_version_to_announce, Info, Link, Opener, CMD_FIRMWARE, CMD_NAME, CMD_SDK_VERSION, CMD_STATUS, PRODUCT_ID, VENDOR_ID};

    const EP_FRAME: u8 = 0x02;
    const EP_CMD: u8 = 0x06;
    const EP_REPLY: u8 = 0x83;
    const CMD_TIMEOUT: Duration = Duration::from_millis(32);

    /// Its three endpoints, opened on alternate setting 1.
    struct Endpoints {
        frame: Endpoint<Bulk, Out>,
        cmd: Endpoint<Interrupt, Out>,
        reply: Endpoint<Interrupt, In>,
    }

    impl Endpoints {
        fn open(interface: &nusb::Interface) -> Result<Self> {
            Ok(Self {
                frame: interface.endpoint::<Bulk, Out>(EP_FRAME)?,
                cmd: interface.endpoint::<Interrupt, Out>(EP_CMD)?,
                reply: interface.endpoint::<Interrupt, In>(EP_REPLY)?,
            })
        }
    }

    struct Usb {
        /// None only for a moment, while the interface is reset.
        eps: Option<Endpoints>,
        /// A read failed or timed out, so its reply may still turn up and be taken for the
        /// answer to the next question (status answers one behind: "ready" while it's busy).
        /// Cleared by draining the replies before the next question.
        stale: bool,
        // Holds the claim on the interface (and the device) while the endpoints are in use.
        interface: nusb::Interface,
    }

    impl Usb {
        fn open(info: &nusb::DeviceInfo) -> Result<(Self, Info)> {
            let device = info.open().wait().map_err(|e| {
                if e.kind() == nusb::ErrorKind::PermissionDenied {
                    anyhow!("no permission to open it: install the udev rule (scripts/70-helios.rules, see README)")
                } else {
                    anyhow!(e)
                }
            })?;
            let interface = device.claim_interface(0).wait().context("claiming its USB interface (another program using it?)")?;
            // The SDK selects alternate setting 1, where the endpoints live.
            interface.set_alt_setting(1).wait().context("selecting its USB alternate setting")?;
            let mut usb = Self { eps: Some(Endpoints::open(&interface)?), stale: false, interface };
            // Give it a moment, drop any stale reply left from an earlier session, ask the
            // firmware version (retrying), and announce a host version it handles well.
            std::thread::sleep(SETTLE);
            usb.drain();
            let firmware = (0..2)
                .find_map(|_| usb.ask(CMD_FIRMWARE).ok())
                .map(|r| u32::from_le_bytes([r[1], r[2], r[3], r[4]]))
                .unwrap_or(0);
            if let Some(v) = sdk_version_to_announce(firmware) {
                let _ = usb.command(CMD_SDK_VERSION, v).or_else(|_| usb.command(CMD_SDK_VERSION, v));
                // A status message it pushed before hearing that may still be waiting.
                usb.drain();
            }
            let name = usb
                .ask(CMD_NAME)
                .map(|r| String::from_utf8_lossy(&r[1..r.iter().skip(1).position(|&b| b == 0).map_or(r.len(), |n| n + 1)]).trim().to_string())
                .unwrap_or_default();
            let place = format!("bus {} address {}", info.bus_id(), info.device_address());
            Ok((usb, Info { name, firmware, place }))
        }

        fn eps(&mut self) -> Result<&mut Endpoints> {
            self.eps.as_mut().ok_or_else(|| anyhow!("endpoints closed"))
        }

        fn read_raw(&mut self, timeout: Duration) -> Result<Vec<u8>> {
            let reply = &mut self.eps()?.reply;
            let len = reply.max_packet_size();
            let c = reply.transfer_blocking(Buffer::new(len), timeout);
            let n = c.actual_len;
            Ok(c.into_result().map_err(|e| anyhow!("reading a reply: {e}"))?[..n].to_vec())
        }

        fn read(&mut self, timeout: Duration) -> Result<Vec<u8>> {
            let r = self.read_raw(timeout);
            self.stale |= r.is_err();
            r
        }

        /// Throws away any replies waiting (a few ms when there are none).
        fn drain(&mut self) {
            while self.read_raw(Duration::from_millis(5)).is_ok() {}
            self.stale = false;
        }

        /// Sends `cmd` and waits for its reply (`cmd | 0x80` first), reading a few times
        /// in case a stale reply is in the way.
        fn ask(&mut self, cmd: u8) -> Result<Vec<u8>> {
            if self.stale {
                self.drain();
            }
            self.command(cmd, 0)?;
            let mut last = Vec::new();
            for _ in 0..3 {
                let r = self.read(CMD_TIMEOUT)?;
                if r.len() >= 5 && r[0] == cmd | 0x80 {
                    return Ok(r);
                }
                last = r;
            }
            bail!("unexpected reply {:02x?} to command {cmd:#04x}", &last[..last.len().min(8)]);
        }
    }

    /// The firmware pauses output for 100 ms after its interface is (re)selected.
    const SETTLE: Duration = Duration::from_millis(110);

    impl Link for Usb {
        fn ready(&mut self) -> Result<bool> {
            if self.stale {
                self.drain();
            }
            self.command(CMD_STATUS, 0)?;
            let r = self.read(CMD_TIMEOUT)?;
            if r.len() < 2 || r[0] != CMD_STATUS | 0x80 {
                bail!("unexpected status reply {:02x?}", &r[..r.len().min(8)]);
            }
            Ok(r[1] != 0)
        }

        fn send_frame(&mut self, frame: &[u8]) -> Result<()> {
            let timeout = Duration::from_millis(8 + (frame.len() >> 5) as u64);
            self.eps()?.frame.transfer_blocking(Buffer::from(frame), timeout).into_result().map_err(|e| anyhow!("sending a frame: {e}"))?;
            Ok(())
        }

        fn command(&mut self, cmd: u8, value: u8) -> Result<()> {
            self.eps()?.cmd.transfer_blocking(Buffer::from([cmd, value]), CMD_TIMEOUT).into_result().map_err(|e| anyhow!("command {cmd:#04x}: {e}"))?;
            Ok(())
        }

        /// Selects its interface again, which makes the firmware reset its endpoints (what
        /// reopening it does, without letting go of the device), then waits out the pause.
        fn reset(&mut self) -> Result<()> {
            self.eps = None;
            self.interface.set_alt_setting(1).wait().context("selecting its USB alternate setting again")?;
            self.eps = Some(Endpoints::open(&self.interface)?);
            std::thread::sleep(SETTLE);
            self.drain();
            Ok(())
        }
    }

    fn helioses() -> Result<Vec<nusb::DeviceInfo>> {
        Ok(nusb::list_devices().wait()?.filter(|d| d.vendor_id() == VENDOR_ID && d.product_id() == PRODUCT_ID).collect())
    }

    /// Every Helios plugged in, with what it reports (or why it couldn't be opened).
    pub fn list() -> Result<Vec<(String, Result<Info>)>> {
        Ok(helioses()?
            .iter()
            .map(|d| (format!("bus {} address {}", d.bus_id(), d.device_address()), Usb::open(d).map(|(_, info)| info)))
            .collect())
    }

    /// Opens the Helios with this name (empty = the first that opens).
    pub fn opener(name: String) -> Opener {
        Box::new(move || {
            let found = helioses()?;
            if found.is_empty() {
                bail!("no Helios DAC on USB (is it plugged in? `lsusb` shows it as 1209:e500)");
            }
            let mut last = None;
            for d in &found {
                match Usb::open(d) {
                    // Opened, but not answering: still starting up after a restart. Treated as
                    // not there yet, so it's tried again rather than used half-awake.
                    Ok((_, info)) if info.firmware == 0 => last = Some(anyhow!("found at {}, but not answering yet", info.place)),
                    Ok((usb, info)) if name.is_empty() || info.name == name => return Ok((Box::new(usb) as Box<dyn Link>, info)),
                    Ok((_, info)) => last = Some(anyhow!("found {:?}, not {name:?}", info.name)),
                    Err(e) => last = Some(e),
                }
            }
            Err(last.unwrap())
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    #[test]
    fn points_pack_into_seven_bytes_and_the_frame_ends_with_rate_count_flags() {
        let p = DacPoint { x: 0xABC, y: 0x123, i: 0xFFF };
        let blank = DacPoint { x: 0, y: 0xFFF, i: 0 };
        let mut out = Vec::new();
        encode(&[p, blank], 20_000, &[Channel::Red, Channel::Intensity], &mut out);
        assert_eq!(&out[..7], &[0xAB, 0xC1, 0x23, 0xFF, 0, 0, 0xFF], "x high, x low|y high, y low, r g b i");
        assert_eq!(&out[7..14], &[0x00, 0x0F, 0xFF, 0, 0, 0, 0]);
        assert_eq!(&out[14..], &[0x20, 0x4E, 2, 0, 2], "20000 pps, 2 points, played once");
        // 12-bit intensity becomes 8-bit colour.
        encode(&[DacPoint { x: 0, y: 0, i: 0x800 }], 20_000, &[Channel::Green], &mut out);
        assert_eq!(&out[3..7], &[0, 0x80, 0, 0]);
    }

    #[test]
    fn no_frame_is_an_exact_multiple_of_the_usb_packet() {
        let mut out = Vec::new();
        for n in 1..MAX_POINTS {
            encode(&vec![DacPoint { x: 1, y: 2, i: 3 }; n], 20_000, &[Channel::Red], &mut out);
            assert_ne!(out.len() % PACKET, 0, "{n} points");
            let count = u16::from_le_bytes([out[out.len() - 3], out[out.len() - 2]]) as usize;
            assert_eq!(count * 7 + 5, out.len(), "the count matches what's sent");
        }
    }

    /// A pretend Helios: ready every other poll, records frames and commands, can be
    /// unplugged, and can fail a few status checks.
    #[derive(Default)]
    struct Fake {
        polls: u32,
        poll_times: Vec<Instant>,
        flaky: u32,
        /// Takes no commands (they time out) until reset, as firmware 5 does on the Pi.
        wedged: bool,
        resets: u32,
        frames: Vec<Vec<u8>>,
        commands: Vec<(u8, u8)>,
        unplugged: bool,
        opens: u32,
    }

    struct FakeLink(Arc<Mutex<Fake>>);

    impl Link for FakeLink {
        fn ready(&mut self) -> Result<bool> {
            let mut f = self.0.lock().unwrap();
            if f.unplugged {
                bail!("disconnected");
            }
            if f.wedged {
                bail!("command 0x03: transfer was cancelled");
            }
            if f.flaky > 0 {
                f.flaky -= 1;
                bail!("timed out");
            }
            f.polls += 1;
            f.poll_times.push(Instant::now());
            Ok(f.polls % 2 == 0)
        }
        fn send_frame(&mut self, frame: &[u8]) -> Result<()> {
            self.0.lock().unwrap().frames.push(frame.to_vec());
            Ok(())
        }
        fn command(&mut self, cmd: u8, value: u8) -> Result<()> {
            self.0.lock().unwrap().commands.push((cmd, value));
            Ok(())
        }
        fn reset(&mut self) -> Result<()> {
            let mut f = self.0.lock().unwrap();
            if f.unplugged {
                bail!("disconnected");
            }
            f.wedged = false;
            f.resets += 1;
            Ok(())
        }
    }

    fn fake() -> (Arc<Mutex<Fake>>, Opener) {
        let state = Arc::new(Mutex::new(Fake::default()));
        let s = state.clone();
        let open: Opener = Box::new(move || {
            let mut f = s.lock().unwrap();
            if f.unplugged {
                bail!("no Helios DAC on USB");
            }
            f.opens += 1;
            Ok((Box::new(FakeLink(s.clone())) as Box<dyn Link>, Info { name: "Test".into(), firmware: 6, place: "bus 1 address 3".into() }))
        });
        (state, open)
    }

    #[test]
    fn the_stream_goes_out_in_whole_frames_once_ready_and_shutdown_stops_it() {
        let (state, open) = fake();
        let cfg = HeliosConfig { frame_points: 100, ..Default::default() };
        let mut dac = HeliosDac::new(open, &cfg, 20_000).unwrap();
        assert_eq!(dac.info().firmware, 6);
        for _ in 0..10 {
            dac.write(&[DacPoint { x: 0x800, y: 0x800, i: 0xFFF }; 64]).unwrap();
        }
        {
            let f = state.lock().unwrap();
            assert_eq!(f.frames.len(), 6, "640 points: six frames of 100, 40 waiting");
            assert!(f.frames.iter().all(|fr| fr.len() == 100 * 7 + 5));
            assert_eq!(f.commands, [(CMD_SHUTTER, 1)], "shutter opened on start");
            assert!(f.polls >= 12, "waited for ready before each frame");
        }
        dac.shutdown().unwrap();
        let f = state.lock().unwrap();
        assert_eq!(f.frames.len(), 7, "the rest went out");
        assert_eq!(f.frames[6].len(), 40 * 7 + 5);
        assert_eq!(f.commands[1..], [(CMD_STOP, 0), (CMD_SHUTTER, 0)]);
    }

    #[test]
    fn unplugged_mid_show_it_keeps_time_and_reconnects() {
        let (state, open) = fake();
        let cfg = HeliosConfig { frame_points: 100, ..Default::default() };
        let mut dac = HeliosDac::new(open, &cfg, 20_000).unwrap();
        dac.write(&[DacPoint { x: 0, y: 0, i: 0 }; 100]).unwrap();
        state.lock().unwrap().unplugged = true;
        let t = Instant::now();
        dac.write(&[DacPoint { x: 0, y: 0, i: 0 }; 400]).unwrap();
        assert!(!dac.connected(), "reported as down while it's missing");
        // 4 frames of 5 ms dropped in real time (reconnecting waits 250 ms, so none of them try).
        assert!(t.elapsed() >= Duration::from_millis(15), "kept real time while missing: {:?}", t.elapsed());
        assert_eq!(state.lock().unwrap().frames.len(), 1);
        state.lock().unwrap().unplugged = false;
        std::thread::sleep(Duration::from_millis(300));
        dac.write(&[DacPoint { x: 0, y: 0, i: 0 }; 100]).unwrap();
        let f = state.lock().unwrap();
        assert_eq!(f.opens, 2, "opened again");
        assert_eq!(f.frames.len(), 2, "and sending again");
        assert!(dac.connected());
        assert_eq!(dac.reconnects(), 1);
    }

    #[test]
    fn a_few_failed_status_checks_are_ridden_out_without_reconnecting() {
        let (state, open) = fake();
        let cfg = HeliosConfig { frame_points: 100, ..Default::default() };
        let mut dac = HeliosDac::new(open, &cfg, 20_000).unwrap();
        state.lock().unwrap().flaky = STATUS_ERRORS - 1;
        dac.write(&[DacPoint { x: 0, y: 0, i: 0 }; 100]).unwrap();
        let f = state.lock().unwrap();
        assert_eq!((f.frames.len(), f.opens, dac.reconnects), (1, 1, 0));
    }

    #[test]
    fn firmware_5_is_told_not_to_push_status_and_later_firmware_is_left_alone() {
        assert_eq!(sdk_version_to_announce(5), Some(4), "the last official release");
        assert_eq!(sdk_version_to_announce(0), Some(4), "version unknown: the safe value");
        assert_eq!(sdk_version_to_announce(6), None);
        assert_eq!(sdk_version_to_announce(7), None);
    }

    #[test]
    fn a_device_that_stops_taking_commands_is_reset_in_place_not_reopened() {
        let (state, open) = fake();
        let cfg = HeliosConfig { frame_points: 100, ..Default::default() };
        let mut dac = HeliosDac::new(open, &cfg, 20_000).unwrap();
        dac.write(&[DacPoint { x: 0, y: 0, i: 0 }; 100]).unwrap();
        state.lock().unwrap().wedged = true;
        let t = Instant::now();
        dac.write(&[DacPoint { x: 0, y: 0, i: 0 }; 100]).unwrap();
        assert!(t.elapsed() < Duration::from_millis(100), "no long wait first: {:?}", t.elapsed());
        let f = state.lock().unwrap();
        assert_eq!((f.frames.len(), f.resets, f.opens), (2, 1, 1), "the frame went out after a reset, no reopen");
        assert_eq!((dac.resets, dac.reconnects, dac.reconnects()), (1, 0, 1));
        assert!(dac.connected());
    }

    #[test]
    fn asks_whether_it_is_ready_only_when_it_is_due() {
        let (state, open) = fake();
        // 100 points at 20K pps: a frame plays for 5 ms.
        let cfg = HeliosConfig { frame_points: 100, ..Default::default() };
        let mut dac = HeliosDac::new(open, &cfg, 20_000).unwrap();
        for _ in 0..3 {
            dac.write(&[DacPoint { x: 0, y: 0, i: 0 }; 100]).unwrap();
        }
        let f = state.lock().unwrap();
        // The pretend device says ready on every other check: checks 2, 4, 6 said ready.
        let t = &f.poll_times;
        for ready in [1, 3] {
            let gap = t[ready + 1] - t[ready];
            assert!(gap >= Duration::from_millis(3), "asked again {gap:?} after it said ready; it's busy for a frame");
        }
    }

    #[test]
    fn config_checks() {
        let ok = HeliosConfig::default();
        assert!(ok.validate(20_000).is_ok());
        assert!(ok.validate(70_000).is_err(), "over the device's rate");
        assert!(HeliosConfig { frame_points: 4096, ..Default::default() }.validate(20_000).is_err(), "4095 at most");
        assert!(HeliosConfig { frame_points: 4095, ..Default::default() }.validate(20_000).is_ok());
        assert!(HeliosConfig { channels: vec![], ..Default::default() }.validate(20_000).is_err());
        let toml: HeliosConfig = toml::from_str("frame_points = 300\nchannels = [\"red\"]").unwrap();
        assert_eq!((toml.frame_points, toml.channels), (300, vec![Channel::Red]));
    }
}
