//! Finds a keyboard on the host and reads keys from it.
//!
//! The show runs headless as a service, so there is no terminal to read: keys come straight
//! from the kernel's input layer (`/dev/input/event*`), which works whether or not anything
//! is logged in. Devices are found by parsing `/proc/bus/input/devices` rather than probing
//! with ioctls, and the input records are read as raw bytes, so this needs no evdev crate.

use std::io::Read;
use std::os::unix::io::AsRawFd;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;

use crate::control::Command;

/// A keypress, once the layout has been applied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Backspace,
    Enter,
    Esc,
    Tab,
    Up,
    Down,
}

/// How long to wait on the keyboards before looking around again: for one plugged in since,
/// and for setup mode handing the keyboard back.
const LOOK_MS: libc::c_int = 1000;
const LOOK: Duration = Duration::from_millis(LOOK_MS as u64);

/// Shared with the engine: true while setup mode has the laser and wants the keyboard to
/// itself. Both sides write it — the watcher when a keyboard turns up, the engine when it
/// closes setup — and the watcher follows it within a second.
#[derive(Clone, Default)]
pub struct Hold(Arc<AtomicBool>);

impl Hold {
    pub fn set(&self, on: bool) {
        self.0.store(on, Ordering::Relaxed);
    }

    fn wanted(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// One keyboard we're listening to.
struct Open {
    path: PathBuf,
    file: std::fs::File,
    /// Whether the kernel is sending this device's keys to us alone.
    grabbed: bool,
    /// Whether taking it over exclusively is allowed at all (see `found`).
    may_grab: bool,
}

/// Watches for keyboards and turns them into commands: `SetupOpen` when one appears, a `Key`
/// per press, and `SetupClose` when the last one goes away.
///
/// It listens to every keyboard the host has rather than the first it finds, because a mouse
/// with macro keys registers as a keyboard too: picking one would sometimes be the mouse,
/// and the typing would never arrive.
pub fn spawn(tx: Sender<Command>, hold: Hold) -> Result<()> {
    std::thread::Builder::new().name("input-keyboard".into()).spawn(move || loop {
        let mut open = found(&[]);
        if open.is_empty() {
            std::thread::sleep(LOOK);
            continue;
        }
        for o in &mut open {
            announce(o, &hold);
        }
        hold.set(true);
        if tx.send(Command::SetupOpen).is_err() {
            return;
        }
        listen(&mut open, &tx, &hold);
        if tx.send(Command::SetupClose).is_err() {
            return;
        }
        hold.set(false);
    })?;
    Ok(())
}

/// Reads keys until every keyboard has gone away.
fn listen(open: &mut Vec<Open>, tx: &Sender<Command>, hold: &Hold) {
    let (mut shift, mut caps) = (false, false);
    let mut buf = [0u8; EVENT];
    while !open.is_empty() {
        let mut fds: Vec<libc::pollfd> =
            open.iter().map(|o| libc::pollfd { fd: o.file.as_raw_fd(), events: libc::POLLIN, revents: 0 }).collect();
        // SAFETY: the array is ours, and its length is what's passed.
        let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, LOOK_MS) };
        if ready < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            eprintln!("keyboard: {}", std::io::Error::last_os_error());
            return;
        }
        let mut gone = Vec::new();
        for (i, fd) in fds.iter().enumerate() {
            let lost = fd.revents & (libc::POLLERR | libc::POLLHUP) != 0;
            if lost || fd.revents & libc::POLLIN == 0 {
                if lost {
                    gone.push(i);
                }
                continue;
            }
            // POLLIN on an input device means at least one whole record is there to read.
            if open[i].file.read_exact(&mut buf).is_err() {
                gone.push(i);
                continue;
            }
            let (kind, code, value) = event(&buf);
            if kind != EV_KEY {
                continue;
            }
            match code {
                SHIFT_L | SHIFT_R => shift = value != 0,
                CAPSLOCK if value == 1 => caps = !caps,
                // 1 = pressed, 2 = held down and repeating, 0 = released.
                _ if value == 1 || value == 2 => {
                    if let Some(key) = map(code, shift, caps) {
                        if tx.send(Command::Key(key)).is_err() {
                            return;
                        }
                    }
                }
                _ => {}
            }
        }
        for i in gone.into_iter().rev() {
            let o = open.remove(i);
            eprintln!("keyboard {}: unplugged", o.path.display());
        }
        if ready == 0 {
            // Nothing being typed: a good moment to match the grab to what setup wants, and
            // to pick up a keyboard plugged in since.
            for o in open.iter_mut() {
                regrab(o, hold);
            }
            let paths: Vec<PathBuf> = open.iter().map(|o| o.path.clone()).collect();
            let mut fresh = found(&paths);
            if !fresh.is_empty() {
                for o in &mut fresh {
                    announce(o, hold);
                }
                open.append(&mut fresh);
                hold.set(true);
                if tx.send(Command::SetupOpen).is_err() {
                    return;
                }
            }
        }
    }
}

fn announce(o: &mut Open, hold: &Hold) {
    regrab(o, hold);
    let shared = if o.may_grab { "" } else { " (shared with this terminal)" };
    eprintln!("keyboard {}: setup mode can use it{shared}", o.path.display());
}

/// Takes the device over, or hands it back, to match what setup mode wants. Grabbed, the
/// console doesn't see these keys, so a password typed on the laser's screen can't also land
/// in a login prompt (and its failed-login log). Released, the keyboard works normally again
/// and `Esc` still reaches us to reopen setup.
fn regrab(o: &mut Open, hold: &Hold) {
    let want = hold.wanted() && o.may_grab;
    if want == o.grabbed {
        return;
    }
    // EVIOCGRAB, i.e. _IOW('E', 0x90, int): direction 1, 4 bytes, type 'E', number 0x90.
    const EVIOCGRAB: libc::c_ulong = 0x4004_4590;
    // SAFETY: an ioctl on a file descriptor we own, with the argument the call expects.
    let done = unsafe { libc::ioctl(o.file.as_raw_fd(), EVIOCGRAB, libc::c_int::from(want)) } == 0;
    if !done && want {
        eprintln!("keyboard {}: can't take exclusive use of it; keys also reach the console", o.path.display());
    }
    o.grabbed = want && done;
}

/// Opens every keyboard the host has that isn't open already.
///
/// Keyboards are only taken over exclusively when the show has no terminal of its own, which
/// is how it runs as a service. Started from a shell, the grab would swallow that shell's
/// Ctrl-C along with everything else, and whoever is at that shell can already see trouble
/// coming; the keys are read either way.
fn found(have: &[PathBuf]) -> Vec<Open> {
    let Ok(listed) = std::fs::read_to_string("/proc/bus/input/devices") else { return Vec::new() };
    // SAFETY: asks about a file descriptor; touches nothing.
    let may_grab = unsafe { libc::isatty(0) } != 1;
    let mut out = Vec::new();
    for name in keyboards(&listed) {
        let path = PathBuf::from("/dev/input").join(name);
        if have.contains(&path) {
            continue;
        }
        match std::fs::File::open(&path) {
            Ok(file) => out.push(Open { path, file, grabbed: false, may_grab }),
            // Reading keyboards needs the `input` group; say so once per device, not per scan.
            Err(e) => eprintln!("keyboard {}: {e}", path.display()),
        }
    }
    out
}

/// One input record: a timestamp of two kernel longs, then type, code and value. The
/// timestamp's width follows the pointer width, which is why it's measured and not assumed.
const EVENT: usize = 2 * std::mem::size_of::<usize>() + 8;
const EV_KEY: u16 = 1;

fn event(buf: &[u8; EVENT]) -> (u16, u16, i32) {
    let at = EVENT - 8;
    let two = |i: usize| u16::from_ne_bytes([buf[i], buf[i + 1]]);
    let four = |i: usize| i32::from_ne_bytes([buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]);
    (two(at), two(at + 2), four(at + 4))
}

const SHIFT_L: u16 = 42;
const SHIFT_R: u16 = 54;
const CAPSLOCK: u16 = 58;
/// Keys that say "this is something you can type on": a letter at each end of the alphabet,
/// and Enter. A power button or a lid switch also registers as a keyboard without them.
const PROOF: [u16; 3] = [30, 44, 28]; // A, Z, Enter

/// The event devices in `/proc/bus/input/devices` that are really keyboards, in the order
/// the kernel lists them.
pub fn keyboards(listed: &str) -> Vec<String> {
    let mut out = Vec::new();
    for block in listed.split("\n\n") {
        let line = |tag: &str| block.lines().find_map(|l| l.strip_prefix(tag));
        let Some(handlers) = line("H: Handlers=") else { continue };
        let Some(event) = handlers.split_whitespace().find(|h| h.starts_with("event")) else { continue };
        if !handlers.split_whitespace().any(|h| h == "kbd") {
            continue;
        }
        let keys = line("B: KEY=").map(bitmap).unwrap_or_default();
        if PROOF.iter().all(|&k| bit(&keys, k)) {
            out.push(event.to_string());
        }
    }
    out
}

/// A `B: KEY=` bitmap: 64-bit words in hex, most significant first, so the last word holds
/// the lowest key codes.
fn bitmap(words: &str) -> Vec<u64> {
    let mut v: Vec<u64> = words.split_whitespace().map(|w| u64::from_str_radix(w.trim(), 16).unwrap_or(0)).collect();
    v.reverse();
    v
}

fn bit(words: &[u64], code: u16) -> bool {
    words.get(code as usize / 64).is_some_and(|w| w >> (code % 64) & 1 == 1)
}

/// US layout: the code, what it types, and what it types with shift.
const PRINTABLE: &[(u16, char, char)] = &[
    (2, '1', '!'), (3, '2', '@'), (4, '3', '#'), (5, '4', '$'), (6, '5', '%'),
    (7, '6', '^'), (8, '7', '&'), (9, '8', '*'), (10, '9', '('), (11, '0', ')'),
    (12, '-', '_'), (13, '=', '+'),
    (16, 'q', 'Q'), (17, 'w', 'W'), (18, 'e', 'E'), (19, 'r', 'R'), (20, 't', 'T'),
    (21, 'y', 'Y'), (22, 'u', 'U'), (23, 'i', 'I'), (24, 'o', 'O'), (25, 'p', 'P'),
    (26, '[', '{'), (27, ']', '}'),
    (30, 'a', 'A'), (31, 's', 'S'), (32, 'd', 'D'), (33, 'f', 'F'), (34, 'g', 'G'),
    (35, 'h', 'H'), (36, 'j', 'J'), (37, 'k', 'K'), (38, 'l', 'L'),
    (39, ';', ':'), (40, '\'', '"'), (41, '`', '~'), (43, '\\', '|'),
    (44, 'z', 'Z'), (45, 'x', 'X'), (46, 'c', 'C'), (47, 'v', 'V'), (48, 'b', 'B'),
    (49, 'n', 'N'), (50, 'm', 'M'), (51, ',', '<'), (52, '.', '>'), (53, '/', '?'),
    (57, ' ', ' '),
    // The number pad, taken as the digits and symbols printed on it whatever Num Lock says.
    (55, '*', '*'), (71, '7', '7'), (72, '8', '8'), (73, '9', '9'), (74, '-', '-'),
    (75, '4', '4'), (76, '5', '5'), (77, '6', '6'), (78, '+', '+'), (79, '1', '1'),
    (80, '2', '2'), (81, '3', '3'), (82, '0', '0'), (83, '.', '.'), (98, '/', '/'),
];

/// A key code and the modifiers in force, as a key the setup screen understands. None for
/// keys it has no use for (function keys, Ctrl, the Windows key).
pub fn map(code: u16, shift: bool, caps: bool) -> Option<Key> {
    match code {
        1 => return Some(Key::Esc),
        14 => return Some(Key::Backspace),
        15 => return Some(Key::Tab),
        28 | 96 => return Some(Key::Enter),
        103 => return Some(Key::Up),
        108 => return Some(Key::Down),
        _ => {}
    }
    let (plain, shifted) = PRINTABLE.iter().find(|(c, _, _)| *c == code).map(|(_, p, s)| (*p, *s))?;
    // Caps Lock is for letters only: it doesn't turn 1 into !.
    let upper = if plain.is_ascii_alphabetic() { shift != caps } else { shift };
    Some(Key::Char(if upper { shifted } else { plain }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Devices as the kernel lists them: a power button, a USB keyboard, a plain mouse, and
    /// a gaming mouse whose macro keys make it a keyboard as far as the kernel is concerned.
    const LISTED: &str = "\
I: Bus=0019 Vendor=0001 Product=0001 Version=0100
N: Name=\"Power Button\"
H: Handlers=kbd event0 
B: EV=3
B: KEY=10000000000000 0

I: Bus=0003 Vendor=413c Product=2113 Version=0111
N: Name=\"Dell KB216 Wired Keyboard\"
H: Handlers=sysrq kbd event3 leds 
B: EV=120013
B: KEY=1000000000007 ff9f207ac14057ff febeffdfffefffff fffffffffffffffe

I: Bus=0003 Vendor=046d Product=c52b Version=0111
N: Name=\"Logitech USB Receiver Mouse\"
H: Handlers=mouse0 event5 
B: EV=17
B: KEY=1f0000 0 0 0 0

I: Bus=0003 Vendor=046d Product=c537 Version=0111
N: Name=\"Logitech G602\"
H: Handlers=sysrq kbd event7 leds 
B: EV=12001f
B: KEY=1000000000007 ff9f207ac14057ff febeffdfffefffff fffffffffffffffe
";

    #[test]
    fn finds_every_keyboard_and_not_the_power_button_or_a_plain_mouse() {
        // Both, in the order the kernel lists them: a mouse with macro keys is also something
        // keys arrive from, and choosing one of the two would sometimes choose wrong.
        assert_eq!(keyboards(LISTED), ["event3", "event7"]);
        assert!(keyboards("").is_empty());
        assert!(keyboards("H: Handlers=kbd event9\nB: KEY=0 0").is_empty(), "no letters, no keyboard");
        assert!(keyboards("H: Handlers=mouse0 event9\nB: KEY=1f0000 0 0 0 0").is_empty(), "a mouse with no keys at all");
    }

    #[test]
    fn the_keyboard_is_only_held_while_setup_asks_for_it() {
        let hold = Hold::default();
        assert!(!hold.wanted(), "the console keeps its keyboard until setup opens");
        hold.set(true);
        assert!(hold.clone().wanted(), "both sides see the same flag");
        hold.set(false);
        assert!(!hold.wanted());
    }

    #[test]
    fn reads_the_key_bitmap_from_the_low_end() {
        // Lowest word last: KEY_A (30) and KEY_ENTER (28) are in it.
        let bits = bitmap("1000000000007 fffffffffffffffe");
        assert!(bit(&bits, 30) && bit(&bits, 28) && bit(&bits, 1));
        assert!(!bit(&bits, 0), "bit 0 is reserved and never set");
        assert!(bit(&bits, 64) && bit(&bits, 65) && bit(&bits, 66), "the high word's low bits");
        assert!(!bit(&bits, 900), "past the end of the bitmap");
    }

    #[test]
    fn applies_shift_and_caps_lock_the_way_a_keyboard_does() {
        let (plain, shift, caps, both) = (
            |c| map(c, false, false),
            |c| map(c, true, false),
            |c| map(c, false, true),
            |c| map(c, true, true),
        );
        assert_eq!(plain(30), Some(Key::Char('a')));
        assert_eq!(shift(30), Some(Key::Char('A')));
        assert_eq!(caps(30), Some(Key::Char('A')));
        assert_eq!(both(30), Some(Key::Char('a')), "caps and shift cancel out");
        assert_eq!(plain(2), Some(Key::Char('1')));
        assert_eq!(shift(2), Some(Key::Char('!')));
        assert_eq!(caps(2), Some(Key::Char('1')), "caps lock leaves the digits alone");
        assert_eq!(plain(57), Some(Key::Char(' ')));
        assert_eq!(plain(72), Some(Key::Char('8')), "the number pad");
        assert_eq!((plain(1), plain(14), plain(28), plain(96), plain(103)), (Some(Key::Esc), Some(Key::Backspace), Some(Key::Enter), Some(Key::Enter), Some(Key::Up)));
        assert_eq!(plain(125), None, "no use for the Windows key");
        // Every printable key types something, and shift never loses a character.
        for &(code, p, s) in PRINTABLE {
            assert_eq!(map(code, false, false), Some(Key::Char(p)), "code {code}");
            assert_eq!(map(code, true, false), Some(Key::Char(s)), "shifted code {code}");
        }
    }

    #[test]
    fn an_input_record_is_read_at_this_machines_width() {
        const { assert!(EVENT == 24 || EVENT == 16, "an input record is two kernel longs plus 8 bytes") };
        let mut buf = [0u8; EVENT];
        let at = EVENT - 8;
        buf[at..at + 2].copy_from_slice(&EV_KEY.to_ne_bytes());
        buf[at + 2..at + 4].copy_from_slice(&30u16.to_ne_bytes());
        buf[at + 4..].copy_from_slice(&1i32.to_ne_bytes());
        assert_eq!(event(&buf), (EV_KEY, 30, 1));
    }

}
