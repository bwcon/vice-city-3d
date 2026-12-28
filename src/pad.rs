//! The gamepad while the menu is there: it moves in the menu, and the game sees one that nobody touches.
//!
//! The runners read pads in ways of their own, but in each of them the title's pad objects hold what came of
//! it after one function, which the title calls through their table. So ours goes into the table.

use std::ffi::c_void;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::UI::Input::KeyboardAndMouse::{VK_DOWN, VK_ESCAPE, VK_LEFT, VK_RIGHT, VK_UP};

use crate::{hook, panel, settings};

/// The table of the pad objects, the place in it of the function that reads a pad, and that function.
const TABLE: usize = 0x65F_1CC0;
const READ: usize = 2;
const READS: usize = 0x7A_4150;
/// The place of the one that puts everything of a pad to rest.
const REST: usize = 14;

/// In a pad object: the buttons as the game gets them, and after them those of the frame before, whether there is a pad, and the sticks (left, down is more).
const BUTTONS: usize = 0x30;
const THERE: usize = 0x45C;
const STICKS: usize = 0x498;

const B: u32 = 1 << 5;
const A: u32 = 1 << 6;
/// Up, right, down, left.
const CROSS: [(u32, u16); 4] = [(1 << 12, VK_UP.0), (1 << 13, VK_RIGHT.0), (1 << 14, VK_DOWN.0), (1 << 15, VK_LEFT.0)];

/// A direction that stays pressed goes on after the first time, then each second one.
const FIRST: Duration = Duration::from_millis(400);
const NEXT: Duration = Duration::from_millis(90);

static WAS: AtomicUsize = AtomicUsize::new(0);
static HAND: Mutex<Hand> = Mutex::new(Hand { buttons: 0, way: None, again: None, ours: false });

type Function = unsafe extern "system" fn(*mut c_void);

/// What the player does on the pad.
struct Hand {
    buttons: u32,
    way: Option<u16>,
    /// When the direction counts again. `None`: it was pressed for the game.
    again: Option<Instant>,
    /// The game does not get the pad.
    ours: bool,
}

impl Hand {
    /// What the menu gets, as keys. `open`: it is there.
    fn moves(&mut self, open: bool, buttons: u32, stick: [f32; 2], now: Instant) -> Option<u16> {
        let fresh = buttons & !self.buttons;
        self.buttons = buttons;
        let [x, y] = stick;
        let pushed = || match (x.abs() > y.abs(), x.abs().max(y.abs()) > 0.6) {
            (_, false) => None,
            (true, _) => Some(if x > 0.0 { VK_RIGHT.0 } else { VK_LEFT.0 }),
            (false, _) => Some(if y > 0.0 { VK_DOWN.0 } else { VK_UP.0 }),
        };
        let way = CROSS.iter().find(|(button, _)| buttons & button != 0).map(|c| c.1).or_else(pushed);
        let turned = way != self.way;
        self.way = way;
        // (The button that closed the menu is not for the game either.)
        self.ours = open || self.ours && buttons != 0;
        if !open {
            self.again = None;
            return None;
        }
        if fresh & B != 0 {
            return Some(VK_ESCAPE.0);
        }
        if fresh & A != 0 {
            return Some(VK_RIGHT.0);
        }
        if turned {
            self.again = Some(now + FIRST);
            return way;
        }
        let again = self.again.filter(|&at| now >= at)?;
        self.again = Some(again.max(now - NEXT) + NEXT);
        way
    }
}

/// Places our function, in a title of this build whose image is at `base`.
///
/// # Safety
/// The title runs at `base`.
pub unsafe fn install(base: usize) -> Result<(), String> {
    let table = base + TABLE;
    // SAFETY: the title's own table.
    unsafe {
        if ((table + READ * 8) as *const usize).read() != base + READS {
            return Err("the game reads its pads in another way".into());
        }
        hook::slot((&raw const table) as *mut c_void, READ, read as *const () as usize, &WAS);
    }
    Ok(())
}

unsafe extern "system" fn read(pad: *mut c_void) {
    // SAFETY: one of the title's pad objects, on its thread for them; first its own function (or the runner's).
    unsafe {
        std::mem::transmute::<usize, Function>(WAS.load(Ordering::Acquire))(pad);
        let at = pad.cast::<u8>();
        if at.add(THERE).read() != 1 {
            return;
        }
        let buttons = at.add(BUTTONS).cast::<u32>();
        let mut hand = HAND.lock().unwrap_or_else(|e| e.into_inner());
        let open = panel::is_open() && settings().on;
        if let Some(key) = hand.moves(open, buttons.read(), at.add(STICKS).cast::<[f32; 2]>().read_unaligned(), Instant::now()) {
            panel::press(key);
        }
        if hand.ours {
            // (What was down before the menu came is let go once.)
            let before = buttons.add(1).read();
            let table = pad.cast::<*const usize>().read();
            std::mem::transmute::<usize, Function>(table.add(REST).read())(pad);
            buttons.cast::<[u32; 2]>().write_unaligned([0, before]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pad_moves_in_the_menu_and_not_in_the_game() {
        let mut hand = Hand { buttons: 0, way: None, again: None, ours: false };
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let still = [0.0; 2];
        let (up, down) = (CROSS[0].0, CROSS[2].0);
        // Closed: the game has it. What was pressed for the game does not move the menu.
        assert_eq!(hand.moves(false, down, still, at(0)), None);
        assert!(!hand.ours);
        assert_eq!([0, 500, 5000].map(|ms| hand.moves(true, down, still, at(ms))), [None; 3]);
        assert!(hand.ours);
        // Once at first, then again and again.
        assert_eq!(hand.moves(true, up, still, at(6000)), Some(VK_UP.0));
        let more = (1..100).filter(|i| hand.moves(true, up, still, at(6000 + i * 10)).is_some()).count();
        assert!((6..=8).contains(&more), "{more}");
        // The stick: down is more. A changes, B closes.
        assert_eq!(hand.moves(true, 0, [0.2, 0.9], at(7100)), Some(VK_DOWN.0));
        assert_eq!(hand.moves(true, 0, [-0.9, 0.2], at(7110)), Some(VK_LEFT.0));
        assert_eq!(hand.moves(true, 0, [0.3, 0.4], at(7120)), None);
        assert_eq!(hand.moves(true, A, still, at(7130)), Some(VK_RIGHT.0));
        assert_eq!(hand.moves(true, A | B, still, at(7140)), Some(VK_ESCAPE.0));
        // The game gets it once B is up.
        assert_eq!(hand.moves(false, B, still, at(7150)), None);
        assert!(hand.ours);
        assert_eq!(hand.moves(false, 0, still, at(7160)), None);
        assert!(!hand.ours);
    }

    static RESTED: AtomicUsize = AtomicUsize::new(0);

    #[test]
    fn the_games_pad_rests_while_the_menu_is_there() {
        unsafe extern "system" fn reads(pad: *mut c_void) {
            // As the title's: what the game had, and then what is down.
            unsafe {
                let buttons = pad.cast::<u8>().add(BUTTONS).cast::<u32>();
                buttons.add(1).write(buttons.read());
                buttons.write(A);
            }
        }
        unsafe extern "system" fn rests(pad: *mut c_void) {
            unsafe { pad.cast::<u8>().add(BUTTONS).cast::<[u32; 2]>().write([0, A]) };
            RESTED.fetch_add(1, Ordering::Relaxed);
        }
        let _menu = panel::ALONE.lock().unwrap_or_else(|e| e.into_inner());
        let mut table = [0usize; 16];
        (table[READ], table[REST]) = (reads as *const () as usize, rests as *const () as usize);
        let mut pad = vec![0u64; 0x4B0 / 8];
        pad[0] = table.as_ptr() as u64;
        let this = pad.as_mut_ptr().cast::<c_void>();
        // SAFETY: an object and a table of this test's.
        unsafe {
            this.cast::<u8>().add(THERE).write(1);
            hook::slot(this, READ, read as *const () as usize, &WAS);
            let frame = || {
                std::mem::transmute::<usize, Function>((&raw const table[READ]).read_volatile())(this);
                (this.cast::<u8>().add(BUTTONS).cast::<[u32; 2]>().read(), RESTED.load(Ordering::Relaxed))
            };
            assert_eq!(frame(), ([A, 0], 0));
            panel::open(true);
            assert_eq!([frame(), frame()], [([0, A], 1), ([0, 0], 2)]);
            panel::open(false);
            // (A is still down since the menu was there.)
            assert_eq!(frame(), ([0, 0], 3));
        }
    }

    /// Against the game's file, where there is one.
    #[test]
    fn the_places_are_in_the_game() {
        let Some(file) = std::env::var_os("S3D_GAME") else { return };
        let file = std::fs::read(file).unwrap();
        let word = |at: usize| u64::from_le_bytes(file[at..at + 8].try_into().unwrap()) as usize;
        // The table's functions, wherever its section lies in the file.
        let table: Vec<u8> = [0x439_ED00usize, 0x85_EC70, READS].iter().flat_map(|f| (0x1_4000_0000 + f).to_le_bytes()).collect();
        let found: Vec<usize> = (0..file.len() - 128).step_by(8).filter(|&at| file[at..at + 24] == table[..]).collect();
        assert_eq!(found.len(), 1);
        assert_eq!(word(found[0] + REST * 8), 0x1_4439_EDC0);
        let code = |rva: usize, n: usize| &file[rva - 0x1000 + 0x400..][..n];
        assert_eq!(code(READS, 6), [0x41, 0x57, 0x41, 0x56, 0x41, 0x55]);
        // `mov dword ptr [rsi+4A8h], 0`: the rest function clears the buttons.
        assert_eq!(code(0x439_EDD1, 10), [0xC7, 0x86, 0xA8, 4, 0, 0, 0, 0, 0, 0]);
    }
}
