//! Light and shadow for each eye.
//!
//! The title makes light and shadow from few rays and averages them over the frames. It keeps that
//! average in buffers that one eye fills after the other, so the left eye would go on from what the
//! right one saw. While the right eye is drawn, the title's pointers lead to buffers of the right
//! eye's own ([`right_eye`]). They are made as the title made its own, so [`listen`] has to be
//! there before the title makes them.
//!
//! What is the same for both eyes, the world's light probes, is brought up to date once. Bounced
//! light, the lamps' shadows and the doorways are looked up from the right eye's own place. (The sun's shadows need
//! nothing: the title sends them for a camera at nought, the same for both eyes.)
//!
//! All of this is what VI-vr-port found (`crates/vi-vr-proxy/src/stereo_temporal.rs` and
//! `stereo_hooks.rs`, GPL-3.0-or-later).

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::Duration;

use windows::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows::Win32::System::Threading::GetCurrentProcess;

use crate::places::{LAMPS, POINTERS, PROBES, SUN_POINTERS};
use crate::{hook, log, screen, twice};

/// Below this nothing is an address.
const LOWEST: usize = 0x1_0000;

// ---- How the title made its buffers -------------------------------------------------------------

/// The title's functions that make a target, a target (other form), a buffer, a buffer of a pool,
/// and the five kinds of view: how each begins.
const MAKERS: [(usize, &[u8]); 9] = [
    (0x0164_7940, &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x68]),
    (0x00CC_2520, &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x78]),
    (0x006E_BAA0, &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x58]),
    (0x01D4_7DA0, &[0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x50]),
    (0x0164_7220, &[0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x38, 0x48, 0x89, 0xD6, 0x48, 0x89, 0xCF]),
    (0x014A_6630, &[0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x38, 0xF6, 0x41, 0x10, 0x04, 0x4C, 0x89, 0xC7]),
    (0x00F7_D260, &[0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x38, 0x4C, 0x89, 0xC6, 0x48, 0x89, 0xD7]),
    (0x006E_B740, &[0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x30, 0x4C, 0x89, 0xC7, 0x48, 0x89, 0xD6, 0x48, 0x89, 0xCB]),
    (0x05A8_C840, &[0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x38, 0x4C, 0x89, 0xC3, 0x48, 0x89, 0xD6]),
];
const TARGET: usize = 0;
const TARGET_EX: usize = 1;
const BUFFER: usize = 2;
const POOLED: usize = 3;
/// The first kind of view. The first three are of textures, the other two of buffers.
const VIEW: usize = 4;
const BUFFER_VIEW: usize = 7;
/// How long the description of each kind of view is.
const VIEW_BYTES: [usize; 5] = [28, 24, 28, 12, 12];
/// The functions as they were.
static MAKE: [AtomicUsize; 9] = [const { AtomicUsize::new(0) }; 9];
static LISTENS: AtomicBool = AtomicBool::new(false);

type F3 = extern "system" fn(usize, usize, usize) -> usize;
type F7 = extern "system" fn(usize, usize, usize, usize, usize, usize, usize) -> usize;
type F8 = extern "system" fn(usize, usize, usize, usize, usize, usize, usize, usize) -> usize;
type F9 = extern "system" fn(usize, usize, usize, usize, usize, usize, usize, usize, usize) -> usize;
type F10 = extern "system" fn(usize, usize, usize, usize, usize, usize, usize, usize, usize, usize) -> usize;

/// The original of maker `$i` as `$f`.
macro_rules! maker {
    ($i:expr, $f:ty) => {
        // SAFETY: the title's function of that form, as it was.
        unsafe { std::mem::transmute::<usize, $f>(MAKE[$i].load(Ordering::Acquire)) }
    };
}

/// What it takes to make a thing once more.
#[derive(Clone, Copy)]
enum Recipe {
    /// Name, description, colour it is cleared to, numbers by place, and the last argument's number.
    Target { ex: bool, name: u64, form: [u8; 16], clear: [u8; 16], numbers: [usize; 3], last: Option<u32> },
    /// Count, stride, flags, usage, three switches.
    Buffer { numbers: [usize; 7] },
    View { kind: usize, of: usize, form: [u8; 32] },
}

#[derive(Default)]
struct Known {
    recipes: HashMap<usize, Recipe>,
    /// By texture, the target it belongs to.
    targets: HashMap<usize, usize>,
    /// By thing, the right eye's.
    twins: HashMap<usize, usize>,
}

static KNOWN: Mutex<Option<Known>> = Mutex::new(None);

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

thread_local! {
    /// Set while this thread makes a twin, which is not to be kept as the title's.
    static OURS: Cell<bool> = const { Cell::new(false) };
}

/// `N` bytes of which the first `bytes` are those at `at`, if they can be read.
///
/// Not by `VirtualQuery`: that looks at each page of the region, which took 40 ms a frame.
fn read<const N: usize>(at: usize, bytes: usize) -> Option<[u8; N]> {
    let mut copy = [0; N];
    // SAFETY: the system copies at most `N` bytes, or says that it cannot.
    let done = at >= LOWEST
        && unsafe { ReadProcessMemory(GetCurrentProcess(), at as _, copy.as_mut_ptr().cast(), bytes.min(N), None) }.is_ok();
    done.then_some(copy)
}

/// The same with noughts for what cannot be read.
fn copy<const N: usize>(at: usize, bytes: usize) -> [u8; N] {
    read(at, bytes).unwrap_or([0; N])
}

fn number(at: usize) -> Option<u32> {
    read(at, 4).map(u32::from_le_bytes)
}

/// The texture of a target.
fn texture_of(target: usize) -> usize {
    usize::from_le_bytes(copy(target + 8, 8))
}

fn keep(made: usize, recipe: Recipe) {
    if made < LOWEST {
        return;
    }
    let texture = if matches!(recipe, Recipe::Target { .. }) { texture_of(made) } else { 0 };
    let mut known = locked(&KNOWN);
    let known = known.get_or_insert_default();
    // ponytail: the twin of a thing that is gone stays in the card's memory; let go of it if sizes change in play.
    known.twins.remove(&made);
    known.recipes.insert(made, recipe);
    if texture != 0 {
        known.targets.insert(texture, made);
    }
}

#[rustfmt::skip]
extern "system" fn target(a: usize, name: usize, old: usize, form: usize, clear: usize, f: usize, g: usize, last: usize) -> usize {
    let recipe = (!OURS.get()).then(|| Recipe::Target {
        ex: false, name: u64::from_le_bytes(copy(name, 8)), form: copy(form, 14), clear: copy(clear, 16), numbers: [g, 0, 0], last: number(last),
    });
    let made = maker!(TARGET, F8)(a, name, old, form, clear, f, g, last);
    if let Some(recipe) = recipe { keep(made, recipe) }
    made
}

#[rustfmt::skip]
extern "system" fn target_ex(a: usize, name: usize, old: usize, form: usize, clear: usize, f: usize, g: usize, h: usize, i: usize, last: usize) -> usize {
    let recipe = (!OURS.get()).then(|| Recipe::Target {
        ex: true, name: u64::from_le_bytes(copy(name, 8)), form: copy(form, 14), clear: copy(clear, 16), numbers: [f, h, i], last: number(last),
    });
    let made = maker!(TARGET_EX, F10)(a, name, old, form, clear, f, g, h, i, last);
    if let Some(recipe) = recipe { keep(made, recipe) }
    made
}

#[rustfmt::skip]
extern "system" fn buffer(count: usize, stride: usize, flags: usize, first: usize, usage: usize, f: usize, g: usize, h: usize, old: usize) -> usize {
    let made = maker!(BUFFER, F9)(count, stride, flags, first, usage, f, g, h, old);
    if !OURS.get() {
        keep(made, Recipe::Buffer { numbers: [count, stride, flags, usage, f, g, h] });
    }
    made
}

extern "system" fn pooled(pool: usize, count: usize, stride: usize, d: usize, usage: usize, f: usize, old: usize) -> usize {
    let made = maker!(POOLED, F7)(pool, count, stride, d, usage, f, old);
    if !OURS.get() {
        // What the title itself does if the pool has no room.
        keep(made, Recipe::Buffer { numbers: [count, stride, 1, usage, 0, f, d] });
    }
    made
}

extern "system" fn view<const KIND: usize>(of: usize, form: usize, old: usize) -> usize {
    let kept = (!OURS.get()).then(|| copy::<32>(form, VIEW_BYTES[KIND]));
    let made = maker!(VIEW + KIND, F3)(of, form, old);
    if let Some(form) = kept.filter(|_| of >= LOWEST) {
        keep(made, Recipe::View { kind: VIEW + KIND, of, form });
    }
    made
}

/// Whether the title at `base` can be listened to: its code is there, as it is in the file.
fn is_whole(base: usize) -> bool {
    // SAFETY: inside the title's image.
    MAKERS.iter().all(|&(rva, entry)| unsafe { std::slice::from_raw_parts((base + rva) as *const u8, entry.len()) } == entry)
}

/// Keeps how the title makes its buffers, from now on. `None`: the title is not there yet.
pub fn listen() -> Option<Result<(), String>> {
    let base = twice::title()?;
    if !is_whole(base) {
        return None;
    }
    let hooks = [
        target as *const () as usize,
        target_ex as *const () as usize,
        buffer as *const () as usize,
        pooled as *const () as usize,
        view::<0> as *const () as usize,
        view::<1> as *const () as usize,
        view::<2> as *const () as usize,
        view::<3> as *const () as usize,
        view::<4> as *const () as usize,
    ];
    Some((|| {
        let mut patches = Vec::new();
        for (i, hook) in hooks.into_iter().enumerate() {
            // SAFETY: functions of the title, compared just now.
            let (patch, was) = unsafe { hook::function(base + MAKERS[i].0, hook)? };
            MAKE[i].store(was, Ordering::Release);
            patches.push(patch);
        }
        // SAFETY: as above.
        unsafe { hook::apply(&patches)? };
        LISTENS.store(true, Ordering::Release);
        Ok(())
    })())
}

// ---- The right eye's own --------------------------------------------------------------------------

/// The right eye's thing for the title's `of`.
fn twin(known: &mut Known, of: usize) -> Option<usize> {
    if let Some(&twin) = known.twins.get(&of) {
        return Some(twin);
    }
    let made = match *known.recipes.get(&of)? {
        // (The first and a later argument are places in memory that things share: a twin shares none.)
        Recipe::Target { ex, name, form, clear, numbers: [a, b, c], last } => {
            let at = |p: &[u8]| p.as_ptr() as usize;
            let name = &raw const name as usize;
            let last = last.as_ref().map_or(0, |n| &raw const *n as usize);
            if ex {
                maker!(TARGET_EX, F10)(0, name, 0, at(&form), at(&clear), a, 0, b, c, last)
            } else {
                maker!(TARGET, F8)(0, name, 0, at(&form), at(&clear), 0, a, last)
            }
        }
        Recipe::Buffer { numbers: [count, stride, flags, usage, f, g, h] } => {
            // The title does not clear a buffer's memory, and in play that is memory something else lay in. The right
            // eye's first pass reads what it takes for the frame before, counts of lists for the card among it.
            let zeros = vec![0u8; count as u32 as usize * (stride & 0xFFF)];
            let first = [zeros.as_ptr() as usize, zeros.len(), 0, 0, 0];
            maker!(BUFFER, F9)(count, stride, flags, first.as_ptr() as usize, usage, f, g, h, 0)
        }
        Recipe::View { kind, of, form } => {
            let of = if kind < BUFFER_VIEW {
                let target = *known.targets.get(&of)?;
                texture_of(twin(known, target)?)
            } else {
                twin(known, of)?
            };
            if of < LOWEST {
                return None;
            }
            maker!(kind, F3)(of, form.as_ptr() as usize, 0)
        }
    };
    (made >= LOWEST).then(|| {
        known.twins.insert(of, made);
        made
    })
}

/// The sun's shadows by rays, an object.
const SUN: usize = 0x08FD_C570;
/// The pyramid of depths, and the view of all of it, which comes with its texture.
const PYRAMID: usize = 0x0876_9F58;
const PYRAMID_VIEW: usize = 0x0876_9F60;
const VIEW_IN_TEXTURE: usize = 40;

/// Where the camera was in the frame before, for each part that asks: place in the title, bytes.
/// (Reflections, bounced light, probes twice, fog twice, a turn of the lit picture, the angle of view.)
const NOTES: [(usize, usize); 9] = [
    (LAMP_TABLE, 40),
    (0x0876_EAF0, 1840),
    (0x0876_A820, 48),
    (0x0876_AA20, 16),
    (0x06B4_DE40, 128),
    (0x0849_BC50, 16),
    (0x06AD_D850, 128),
    (0x076B_9000, 2),
    (0x07B9_7C00, 4),
];
/// Which lamp was which in the frame before. It owns memory, so the right eye begins with an empty one.
const LAMP_TABLE: usize = 0x0876_9DA0;
/// Counters that each pass moves on by one, and the most they hold: both eyes take the same number.
const COUNTERS: [(usize, u32); 2] = [(0x0849_BC60, 7), (0x07B9_9EB0, 0xFFFF)];

/// The right eye's notes; empty: it has none yet.
static NOTED: Mutex<[Vec<u8>; NOTES.len()]> = Mutex::new([const { Vec::new() }; NOTES.len()]);

/// Microseconds that [`right_eye`] took, for the log.
pub static SPENT: AtomicU32 = AtomicU32::new(0);

/// The title's pointers lead to the right eye's buffers until this is dropped.
pub struct RightEye {
    base: usize,
    /// Place, the title's, the right eye's.
    pointers: Vec<(usize, usize, usize)>,
    left: [Vec<u8>; NOTES.len()],
}

/// The right eye's last frame is long gone: it begins with what the left one knows.
pub fn forget() {
    // (But for the lamps' table, the first, which stays the owner of its memory.)
    locked(&NOTED)[1..].iter_mut().for_each(Vec::clear);
}

/// Gives the title the right eye's memory of light. `None`: it was not asked for, or not possible.
///
/// # Safety
/// On the title's render thread with its image at `base`, between two passes.
pub unsafe fn right_eye(base: usize) -> Option<RightEye> {
    if !LISTENS.load(Ordering::Acquire) || !crate::settings().light {
        return None;
    }
    let clock = std::time::Instant::now();
    let mut eye = RightEye { base, pointers: Vec::with_capacity(512), left: Default::default() };
    let (mut missed, before) = (Vec::new(), OURS.replace(true));
    let mut known = locked(&KNOWN);
    let known = known.get_or_insert_default();
    let twins = known.twins.len();
    // SAFETY: places in the title's image, and in an object of its own.
    unsafe {
        let sun = ((base + SUN) as *const usize).read();
        let there = read::<880>(sun, 880).is_some();
        let suns = SUN_POINTERS.iter().filter(|_| there).map(|at| sun + at);
        for at in POINTERS.iter().flat_map(|&(rva, count)| (0..count).map(move |i| base + rva + i * 8)).chain(suns) {
            let was = (at as *const usize).read();
            if was < LOWEST {
                continue;
            }
            match twin(known, was) {
                Some(twin) => eye.pointers.push((at, was, twin)),
                None => missed.push(at.wrapping_sub(base)),
            }
        }
        let pyramid = eye.pointers.iter().find(|p| p.0 == base + PYRAMID).map(|p| texture_of(p.2));
        let whole = pyramid.map_or(0, |texture| usize::from_le_bytes(copy(texture + VIEW_IN_TEXTURE, 8)));
        if whole >= LOWEST {
            eye.pointers.push((base + PYRAMID_VIEW, ((base + PYRAMID_VIEW) as *const usize).read(), whole));
        }
        for &(at, _, twin) in &eye.pointers {
            (at as *mut usize).write_volatile(twin);
        }
        let noted = locked(&NOTED);
        for (i, (rva, bytes)) in NOTES.into_iter().enumerate() {
            let at = (base + rva) as *mut u8;
            eye.left[i] = std::slice::from_raw_parts(at, bytes).to_vec();
            if !noted[i].is_empty() {
                std::ptr::copy_nonoverlapping(noted[i].as_ptr(), at, bytes);
            } else if rva == LAMP_TABLE {
                at.write_bytes(0, bytes);
            }
        }
        for (rva, most) in COUNTERS {
            let at = (base + rva) as *mut u32;
            at.write_volatile(at.read_volatile().wrapping_sub(1) & most);
        }
    }
    OURS.set(before);
    SPENT.fetch_add(clock.elapsed().as_micros() as u32, Ordering::Relaxed);
    let new = known.twins.len() - twins;
    static SAID: AtomicU32 = AtomicU32::new(0);
    if new > 0 && SAID.fetch_add(1, Ordering::Relaxed) < 40 {
        log(&format!(
            "light: the right eye has {} things of its own, {new} of them new; {} have no recipe {:x?}; {} recipes",
            eye.pointers.len(),
            missed.len(),
            &missed[..missed.len().min(12)],
            known.recipes.len()
        ));
    }
    Some(eye)
}

impl Drop for RightEye {
    fn drop(&mut self) {
        // SAFETY: as in `right_eye`, on the same thread.
        unsafe {
            for &(at, was, twin) in &self.pointers {
                // (If the title put something new there, that stays.)
                if (at as *const usize).read_volatile() == twin {
                    (at as *mut usize).write_volatile(was);
                }
            }
            let mut noted = locked(&NOTED);
            for (i, (rva, bytes)) in NOTES.into_iter().enumerate() {
                let at = (self.base + rva) as *mut u8;
                noted[i] = std::slice::from_raw_parts(at, bytes).to_vec();
                std::ptr::copy_nonoverlapping(self.left[i].as_ptr(), at, bytes);
            }
        }
    }
}

// ---- The world's light probes, once for both eyes ---------------------------------------------------

/// Set while the second pass runs: the probes are up to date.
static PROBES_DONE: AtomicBool = AtomicBool::new(false);

pub fn probes_done(done: bool) {
    PROBES_DONE.store(done && crate::settings().light, Ordering::Release);
}

/// One more call of that kind, which also binds what the rest of the list needs: that part alone is [`BIND`].
const PROBE_BINDS: (usize, [u8; 5]) = (0x015B_5550, [0xE8, 0x0B, 0x49, 0xFD, 0x01]);
const BIND: usize = 0x0357_4440;
/// Two calls that clear three tables of the probes, by number, along with some of the eye's own.
const CLEARS: [(usize, [u8; 5]); 2] =
    [(0x0358_9B2D, [0xE8, 0x7E, 0xF4, 0xFF, 0xFF]), (0x0358_9B47, [0xE8, 0x64, 0xF4, 0xFF, 0xFF])];
const CLEARED: [usize; 3] = [0x0876_C930, 0x0876_C7A0, 0x0876_CAD0];

fn callee(base: usize, (rva, code): (usize, [u8; 5])) -> usize {
    (base + rva + 5).wrapping_add_signed(i32::from_le_bytes([code[1], code[2], code[3], code[4]]) as isize)
}

extern "system" fn probe_binds() {
    let base = twice::base();
    let to = if PROBES_DONE.load(Ordering::Acquire) { base + BIND } else { callee(base, PROBE_BINDS) };
    // SAFETY: what the title calls here, or a part of it. Neither takes anything.
    unsafe { std::mem::transmute::<usize, extern "system" fn()>(to)() }
}

/// In the second pass the clearing goes to tables that nobody reads.
extern "system" fn clear(which: usize) -> usize {
    let base = twice::base();
    // SAFETY: what the title calls here.
    let original: extern "system" fn(usize) -> usize = unsafe { std::mem::transmute(callee(base, CLEARS[0])) };
    if !PROBES_DONE.load(Ordering::Acquire) || which >= 2 {
        return original(which);
    }
    let before = OURS.replace(true);
    let mut aside = Vec::new();
    {
        let mut known = locked(&KNOWN);
        let known = known.get_or_insert_default();
        for table in CLEARED {
            let at = (base + table + which * 8) as *mut usize;
            // SAFETY: the title's pointer, which only this list's thread uses now.
            unsafe {
                let was = at.read_volatile();
                if let Some(twin) = twin(known, was) {
                    at.write_volatile(twin);
                    aside.push((at, was));
                }
            }
        }
    }
    OURS.set(before);
    let result = original(which);
    for (at, was) in aside {
        // SAFETY: as above.
        unsafe { at.write_volatile(was) };
    }
    result
}

// ---- Shadows from the right eye's place ---------------------------------------------------------------

#[repr(C, align(16))]
struct Offset([f32; 4]);

/// In place of the title's call that says how far the camera is from where the lamps were placed for:
/// nought for the main picture, whose right eye is away from there.
extern "system" fn lamps(offset: usize) -> usize {
    let base = twice::base();
    // SAFETY: what the title calls here, with what it gave.
    let original: extern "system" fn(usize) -> usize = unsafe { std::mem::transmute(callee(base, LAMPS[0])) };
    if let Some((_, [x, y, z], _)) = twice::right_eye_now(base).filter(|_| offset >= LOWEST && crate::settings().light) {
        // SAFETY: four numbers of the title's.
        if unsafe { (offset as *const [f32; 3]).read_unaligned() } == [0.0; 3] {
            let away = Offset([x, y, z, 0.0]);
            return original(&raw const away as usize);
        }
    }
    original(offset)
}

/// Whether the title's code is as [`install`] knows it.
static KNOWN_CODE: AtomicBool = AtomicBool::new(false);

/// Tells all of the title's threads how far this pass's eye is from where the lamps were placed for.
/// The title only ever sends nought from the main picture, so its lists do not all send it before they
/// use it: those would have what the thread sent last, which can be the other eye's.
///
/// # Safety
/// On the title's render thread while no list is recorded.
pub unsafe fn place_lamps(delta: [f32; 3]) {
    if !KNOWN_CODE.load(Ordering::Acquire) {
        return;
    }
    let base = twice::base();
    let [x, y, z] = if crate::settings().light { delta } else { [0.0; 3] };
    let away = Offset([x, y, z, 0.0]);
    // SAFETY: the title's function; from its render thread it writes for all six.
    let send: extern "system" fn(usize) -> usize = unsafe { std::mem::transmute(callee(base, LAMPS[0])) };
    send(&raw const away as usize);
}

/// The places from where the title sends the grid of bounced light, relative to a viewport's place:
/// two calls and two jumps to one function. The viewport is a list's own copy, from the left eye.
/// Looked up from there, the right eye's surfaces would lie a few centimetres to the left, and those
/// that face right would lie inside things, where it is dark.
const BOUNCED: [(usize, [u8; 5]); 4] = [
    (0x0525_BBC8, [0xE9, 0x53, 0x0F, 0x00, 0x00]),
    (0x0020_5BC8, [0xE9, 0x53, 0x6F, 0x05, 0x05]),
    (0x0020_562B, [0xE8, 0xF0, 0x74, 0x05, 0x05]),
    (0x025C_F764, [0xE8, 0xB7, 0xD3, 0xC8, 0x02]),
];

extern "system" fn bounced(viewport: usize) -> usize {
    // SAFETY: what the title calls here, with its viewport or a copy that is ours.
    let original: extern "system" fn(usize) -> usize = unsafe { std::mem::transmute(callee(twice::base(), BOUNCED[0])) };
    let right = if right() { unsafe { twice::for_right_eye(viewport, false) } } else { None };
    let Some(right) = right else { return original(viewport) };
    static SAID: AtomicBool = AtomicBool::new(false);
    if !SAID.swap(true, Ordering::Relaxed) {
        log("light: the right eye looks up bounced light from its own place");
    }
    original(&raw const right as usize)
}

/// The call that sends the table of all lamps' shadows for the next frame, which the title works on while it draws a
/// pair. The right eye is drawn later than the title counts on: with the next table, lamps shine without a shadow in
/// that eye. (Seen in SUSPECT Native, both eyes at one place: 9.5 % of the pairs, and 0.2 % with this.)
const SHADOWS_SENT: (usize, [u8; 5]) = (0x050C_A7F2, [0xE8, 0x89, 0xA1, 0x13, 0xFB]);
/// Longer than any pair takes, should one never end. (The longest of 3463 was 61 ms.)
const LONGEST_PAIR: Duration = Duration::from_millis(80);

struct Pair(Mutex<bool>, Condvar);
static PAIR: Pair = Pair(Mutex::new(false), Condvar::new());

impl Pair {
    fn set(&self, drawn: bool) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = drawn;
        self.1.notify_all();
    }

    fn wait(&self) {
        let drawn = self.0.lock().unwrap_or_else(|e| e.into_inner());
        drop(self.1.wait_timeout_while(drawn, LONGEST_PAIR, |drawn| *drawn));
    }
}

/// A pair is being drawn from here on, or is over.
pub fn pair(drawn: bool) {
    PAIR.set(drawn);
}

extern "system" fn shadows_sent(table: usize) -> usize {
    PAIR.wait();
    // SAFETY: what the title calls here, with what it gave.
    unsafe { std::mem::transmute::<usize, extern "system" fn(usize) -> usize>(callee(twice::base(), SHADOWS_SENT))(table) }
}

// ---- How bright lamps are, how bright the picture is, and doorways -------------------------------------

/// The list that draws surfaces: its call that names its context, and the one before it reads the lamps.
const SURFACES: (usize, [u8; 5]) = (0x00FD_2E11, [0xE8, 0xDA, 0xA2, 0x4C, 0x01]);
const BEFORE_LAMPS: (usize, [u8; 5]) = (0x00FD_2E28, [0xE8, 0xB3, 0x1F, 0x0F, 0xFF]);
/// How the mirror map's list ends (title+0x107D002), which works out the lamps' brightness for surfaces.
/// The light's list writes another one over it, and the mirror map is drawn once for both eyes.
/// In many places the title draws no mirror map: another function is in its list, and surfaces have the brightness of
/// the light's list. Worked out for the right eye alone, rooms behind windows were lit in that eye only.
const LAMP_EXPOSURE: usize = 0x050C_C340;
const LAMP_BEGIN: usize = 0x052D_22E0;
const LAMP_COMPUTE: usize = 0x035C_C350;
const LAMP_END: usize = 0x04FA_7AB0;

/// The kind and the function of the mirror map's list if it draws one.
const MIRROR_MAP: (u32, usize) = (18, 0x0107_CBB0);
static MIRRORS_DRAWN: AtomicBool = AtomicBool::new(false);

/// Between two passes: `lists` are the kinds and functions that ran for the left eye.
pub fn mirrors(mut lists: impl Iterator<Item = (u32, usize)>) {
    let drawn = lists.any(|list| list == MIRROR_MAP);
    static SAID: AtomicU32 = AtomicU32::new(0);
    if MIRRORS_DRAWN.swap(drawn, Ordering::AcqRel) != drawn && SAID.fetch_add(1, Ordering::Relaxed) < 10 {
        log(if drawn { "light: the title draws its mirror map" } else { "light: the title draws no mirror map now" });
    }
}

thread_local! {
    static CONTEXT: Cell<usize> = const { Cell::new(0) };
}

/// Whether the right eye's lists are being recorded, with all that is here turned on.
fn right() -> bool {
    screen::pass() == Some(1) && crate::settings().light
}

extern "system" fn surfaces(a: u8, context: usize, c: u32) -> usize {
    CONTEXT.set(context);
    // SAFETY: what the title calls here.
    unsafe { std::mem::transmute::<usize, extern "system" fn(u8, usize, u32) -> usize>(callee(twice::base(), SURFACES))(a, context, c) }
}

extern "system" fn before_lamps(a: u8) -> u32 {
    let (base, context) = (twice::base(), CONTEXT.replace(0));
    // SAFETY: four functions of the title's as its own list calls them, then what it calls here.
    unsafe {
        // Also when both eyes share the light: in SUSPECT Native the card did not come to an end without this step.
        if screen::pass() == Some(1) && context >= LOWEST && MIRRORS_DRAWN.load(Ordering::Acquire) {
            std::mem::transmute::<usize, extern "system" fn(f32)>(base + LAMP_EXPOSURE)(1.0);
            std::mem::transmute::<usize, extern "system" fn(usize, u32)>(base + LAMP_BEGIN)(context, 4);
            std::mem::transmute::<usize, extern "system" fn(u32, u32)>(base + LAMP_COMPUTE)(1, 0);
            std::mem::transmute::<usize, extern "system" fn(usize)>(base + LAMP_END)(context);
        }
        std::mem::transmute::<usize, extern "system" fn(u8) -> u32>(callee(base, BEFORE_LAMPS))(a)
    }
}

/// The picture's last touches, and in them: the exposure's new value, two ways to read it back, and
/// the processor's own average.
const EXPOSURE: [(usize, &[u8]); 5] = [
    (0x017B_D7F0, &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0xB8, 0x48, 0x12]),
    (0x025F_32E0, &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x58]),
    (0x00B9_6AA0, &[0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x81, 0xEC, 0x10, 0x01]),
    (0x01FB_4580, &[0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x81, 0xEC, 0xA8]),
    (0x0119_AB00, &[0x48, 0x83, 0xEC, 0x48, 0xC5, 0xFA, 0x10, 0x81, 0x10, 0x02]),
];
static EXPOSURE_WAS: [AtomicUsize; 5] = [const { AtomicUsize::new(0) }; 5];
/// Which of the two exposures is the new one. The last touches move it on.
const EXPOSURE_TURN: usize = 0x0765_A644;
static LEFT_TURN: AtomicU32 = AtomicU32::new(0);

macro_rules! exposure {
    ($i:expr, $f:ty) => {
        // SAFETY: the title's function of that form, as it was.
        unsafe { std::mem::transmute::<usize, $f>(EXPOSURE_WAS[$i].load(Ordering::Acquire)) }
    };
}

/// Both eyes take the same turn, so the right one finds what the left one worked out.
extern "system" fn last_touches(a: u32, b: usize) -> usize {
    // SAFETY: a number of the title's that only this function changes.
    let turn = unsafe { &*((twice::base() + EXPOSURE_TURN) as *const AtomicU32) };
    if right() {
        turn.store(LEFT_TURN.load(Ordering::Acquire), Ordering::Release);
    } else {
        LEFT_TURN.store(turn.load(Ordering::Acquire), Ordering::Release);
    }
    exposure!(0, extern "system" fn(u32, usize) -> usize)(a, b)
}

extern "system" fn new_exposure(a: usize, b: usize, c: usize, d: usize, e: usize, f: u32) -> f64 {
    if right() {
        return 0.0;
    }
    exposure!(1, extern "system" fn(usize, usize, usize, usize, usize, u32) -> f64)(a, b, c, d, e, f)
}

extern "system" fn read_back<const I: usize>(a: u32, b: usize) -> f64 {
    if right() {
        return 0.0;
    }
    exposure!(I, extern "system" fn(u32, usize) -> f64)(a, b)
}

/// Once a picture, and only after both eyes began with the same value.
extern "system" fn average(a: usize) -> f64 {
    if screen::pass() == Some(0) && crate::settings().light {
        return 0.0;
    }
    exposure!(4, extern "system" fn(usize) -> f64)(a)
}

/// The call that asks which part of the picture a doorway shows. The answer is the left eye's.
const DOORWAY: (usize, [u8; 5]) = (0x0538_3196, [0xE8, 0x45, 0x14, 0x07, 0xFD]);

extern "system" fn doorway(part: *mut [f32; 4]) {
    if right() && !part.is_null() {
        // SAFETY: what the title wants filled: all of the picture.
        return unsafe { part.write_unaligned([-1.0, -1.0, 1.0, 1.0]) };
    }
    // SAFETY: what the title calls here.
    unsafe { std::mem::transmute::<usize, extern "system" fn(*mut [f32; 4])>(callee(twice::base(), DOORWAY))(part) }
}

/// Once a tick, the title's copy of the planes of all doorways and windows to where the card reads them.
const PLANES: (usize, [u8; 5]) = (0x016F_07F8, [0xE8, 0x63, 0xFD, 0x84, 0x04]);
/// Each begins with its middle, relative to the camera, which is the left eye.
const PLANE: usize = 20;
/// The title's buffers for them: up to three, which take turns by the tick.
const PLANES_RING: usize = 0x0840_6428;
/// The title says with this that it is through with writing to a buffer, and its record of that.
const WRITTEN: (usize, &[u8]) = (0x04E8_ABE0, &[0x49, 0x89, 0xC8, 0x48, 0x8B, 0x49, 0x10, 0x48, 0x85, 0xC9]);
/// Where they went, and what they were.
static PLANES_SENT: Mutex<(usize, Vec<u8>)> = Mutex::new((0, Vec::new()));

extern "system" fn planes(to: usize, from: usize, bytes: usize) -> usize {
    // SAFETY: what the title calls here, a copy of memory, and the same read once more.
    unsafe {
        let copied = std::mem::transmute::<usize, extern "system" fn(usize, usize, usize) -> usize>(callee(twice::base(), PLANES))(to, from, bytes);
        if screen::pass() == Some(0) && to >= LOWEST && from >= LOWEST && bytes != 0 {
            *locked(&PLANES_SENT) = (to, std::slice::from_raw_parts(from as *const u8, bytes).to_vec());
        }
        copied
    }
}

/// Moves the planes to where the right eye, `delta` away, sees them. A surface near one is lit as
/// outdoors or as indoors by its side of it, so a closed garage door was dark for one eye alone.
///
/// The next tick sends all of them anew, so nothing is put back.
///
/// # Safety
/// Between two passes, while the card does nothing.
pub unsafe fn move_planes(base: usize, delta: [f32; 3]) {
    let (to, mut sent) = std::mem::take(&mut *locked(&PLANES_SENT));
    if sent.is_empty() || !crate::settings().light {
        return;
    }
    for plane in sent.chunks_exact_mut(PLANE).filter(|p| p[..12] != [0; 12]) {
        for (number, delta) in plane.chunks_exact_mut(4).zip(delta) {
            let moved = f32::from_le_bytes([number[0], number[1], number[2], number[3]]) - delta;
            number.copy_from_slice(&moved.to_le_bytes());
        }
    }
    // SAFETY: the title wrote as much there in this tick, and its three buffers stay.
    let buffer = unsafe {
        std::ptr::copy_nonoverlapping(sent.as_ptr(), to as *mut u8, sent.len());
        let ring = ((base + PLANES_RING) as *const usize).read();
        // (A buffer's memory for the processor, and for the card. On the console both are the same.)
        let word = |at: usize| usize::from_le_bytes(copy(at, 8));
        (0..3).map(|i| word(ring + i * 8)).find(|&b| b >= LOWEST && [word(b + 0x18), word(b + 0x38)].contains(&to))
    };
    // SUSPECT Native copies a buffer to the card as the title says that it is through with it, and not later.
    if let Some(object) = buffer {
        // Its memory, its length twice, no device (so the title's own part does nothing), its length, all of it, the
        // buffer, and that it was written to.
        let bytes = sent.len();
        let record = [to, bytes | bytes << 32, 0, bytes, 0, 0, object, 2 << 32];
        // SAFETY: the title's function and a record as the title makes it, on its render thread.
        unsafe { std::mem::transmute::<usize, extern "system" fn(usize) -> usize>(base + WRITTEN.0)(record.as_ptr() as usize) };
    }
    static SAID: AtomicBool = AtomicBool::new(false);
    if !SAID.swap(true, Ordering::Relaxed) {
        let kind = buffer.map(|b| u16::from_le_bytes(copy(b + 0x10, 2)));
        log(&format!("light: the right eye has its own planes of {} doorways, in a buffer of the kind {kind:x?}", sent.len() / PLANE));
    }
}

/// The lit windows of far buildings: how many the tick has, and what the card draws those with that are to be seen.
/// (title+0x35C7530 once a tick, and title+0x35C4CB0 in the light's list.)
const WINDOWS: usize = 0x087B_A540;
const WINDOWS_DRAWN: usize = 0x087B_A5B8;
/// Four corners, and no window yet.
const NO_WINDOW: [u32; 4] = [4, 0, 0, 0];
/// The title says with this that the card is to see what the processor wrote: where, and how many bytes.
const WRITE_BACK: (usize, &[u8]) = (0x04E4_B670, &[0x48, 0x8D, 0x44, 0x0A, 0xFF, 0x48, 0x83, 0xE1, 0xC0]);

/// Has the card count the lit windows of far buildings from nought for the right eye too.
///
/// The light's list adds each one that is to be seen to a number that only the tick sets to nought. The right eye had
/// the left one's windows as well, so rooms were lit in that eye alone.
///
/// # Safety
/// Between two passes, while the card does nothing.
pub unsafe fn count_windows(base: usize) {
    // SAFETY: two numbers of the title's; the second names 16 bytes of this tick's if the first is not nought.
    unsafe {
        let at = ((base + WINDOWS_DRAWN) as *const usize).read();
        if ((base + WINDOWS) as *const u32).read() == 0 || at < LOWEST {
            return;
        }
        let was = (at as *const [u32; 4]).read_volatile();
        if was[0] != NO_WINDOW[0] {
            return;
        }
        (at as *mut [u32; 4]).write_volatile(NO_WINDOW);
        std::mem::transmute::<usize, extern "system" fn(usize, usize)>(base + WRITE_BACK.0)(at, 16);
        static MOST: AtomicU32 = AtomicU32::new(0);
        if MOST.fetch_max(was[1], Ordering::Relaxed) == 0 && was[1] != 0 {
            log(&format!("light: the left eye left {} lit windows of far buildings, counted from nought again", was[1]));
        }
    }
}

/// The windows with a room behind them: the sets of this tick, as room for how many, how many, and where they are.
/// (title+0x35D3870 makes them once a tick, and title+0x35D4D20 counts in the light's list.)
const ROOMS: usize = 0x06B5_26F0;
const ROOM_SET: usize = 0x48;
/// Where a set says what the card draws it with: twice how many corners, how many windows, and three of nought.
const ROOM_NUMBERS: usize = 0x20;
/// How many corners: of a pane, and of the room behind it.
const ROOM_CORNERS: [usize; 2] = [0x08D3_B980, 0x08D3_B990];

/// Has the card count the windows with a room behind them from nought for the right eye too.
///
/// The card adds each one that is to be seen to numbers that only the tick sets to nought. The right eye had the left
/// one's as well, so each pane and its room were drawn twice there.
///
/// # Safety
/// Between two passes, while the card does nothing.
pub unsafe fn count_rooms(base: usize) {
    // SAFETY: the title's list of this tick's sets, whose numbers are memory of this tick's.
    unsafe {
        let list = ((base + ROOMS) as *const usize).read();
        if list < LOWEST {
            return;
        }
        let sets = ((list + 8) as *const usize).read();
        let count = if sets < LOWEST { 0 } else { ((list + 4) as *const u32).read().min(*(list as *const u32)) as usize };
        let [pane, room] = ROOM_CORNERS.map(|at| ((base + at) as *const u32).read());
        let mut done = 0;
        for set in 0..count {
            let at = ((sets + set * ROOM_SET + ROOM_NUMBERS) as *const usize).read();
            if at < LOWEST {
                continue;
            }
            let was = (at as *const [u32; 10]).read_volatile();
            if [was[0], was[5]] != [pane, room] || pane == 0 {
                continue;
            }
            (at as *mut [u32; 10]).write_volatile([pane, 0, 0, 0, 0, room, 0, 0, 0, 0]);
            std::mem::transmute::<usize, extern "system" fn(usize, usize)>(base + WRITE_BACK.0)(at, 40);
            done += 1;
        }
        static SAID: AtomicBool = AtomicBool::new(false);
        if done != 0 && !SAID.swap(true, Ordering::Relaxed) {
            log(&format!("light: windows with a room behind them are counted from nought for the right eye, in {done} of {count} sets"));
        }
    }
}

/// What the sun's shadow maps are looked up with: two blocks in turn, the one that is drawn with being
/// the other than this number says, and in it the camera, whose fourth row is its place.
const CASCADES: usize = 0x084D_C9C0;
const CASCADES_SIZE: usize = 0x3360;
const CASCADES_PLACE: usize = 0x2F50 + 0x30;
const CASCADES_TURN: usize = 0x0852_7A90;

/// The constants of the sun's rays, for each viewport, and in them how far the camera moved since the
/// frame before.
const RAYS_CONSTANTS: usize = 0x60;
const RAYS_CONSTANTS_SIZE: usize = 240;
const RAYS_MOVED: usize = 0x30;

/// How far the camera moved since the frame before, once more for bounced light and for reflections. The
/// tick writes both for the left eye. In a turn the right eye goes another way, and with the left one's
/// numbers its light of the frame before lay beside its surfaces.
const MOVED: [usize; 2] = [0x0876_A1B0, 0x0876_E1E0];

/// Reflections take turns by the count of presents, which goes on by two for each pair: one eye always had
/// the even ones. The count of ticks, which they also use, is the same for both eyes. These are the last
/// five bytes of `mov eax, [the count]`, as they were and with the other place.
const REFLECTION_TURN: (usize, [u8; 5], [u8; 5]) = (0x0358_F363, [0x05, 0x44, 0x44, 0x3B, 0x07], [0x05, 0x88, 0xEE, 0x1D, 0x05]);

/// Places that light and shadow keep outside the viewport: where, what was there, and what is there now.
/// They are back when this is dropped.
pub struct Places(Vec<(usize, [f32; 3], [f32; 3])>);

/// What only a tick changes: whose turn it is among bounced light's, the probes' and the lamps' buffers, and
/// the camera's way.
pub fn ticks(base: usize) -> [u32; 8] {
    let at = [0x0876_A128, 0x0876_AA30, 0x08D4_2238, 0x0876_E1F0, 0x0A21_0D14, MOVED[0], MOVED[0] + 4, MOVED[0] + 8];
    // SAFETY: numbers in the title's image.
    at.map(|at| unsafe { ((base + at) as *const u32).read_volatile() })
}

/// Moves what bounced light and reflections know of the camera's way by `more`: how much farther the right
/// eye moved than the left one did.
///
/// # Safety
/// As [`move_sun`].
pub unsafe fn move_way(base: usize, more: [f32; 3]) -> Places {
    let mut places = Places(Vec::new());
    // SAFETY: by the caller, numbers in the title's image.
    MOVED.iter().for_each(|at| unsafe { places.move_by(base + at, more) });
    places
}

/// Moves the place that the sun's shadow maps are looked up from by `delta`. It is relative to the
/// title's camera, so it is nought for the left eye. Where the rays' shadows of the frame before do not
/// fit, as in motion, these maps are used, and with the left eye's place whole walls were dark (the same
/// as VI-vr-port found). `more`: how much farther the right eye moved than the left one did.
///
/// # Safety
/// Between two passes, with the title's image at `base`; `viewport` is the one that is drawn with.
pub unsafe fn move_sun(base: usize, viewport: usize, delta: [f32; 3], more: [f32; 3]) -> Places {
    let mut places = Places(Vec::new());
    // SAFETY: numbers in the title's image and in an object that lives as long as it, which only its
    // lists read now.
    unsafe {
        let turn = ((base + CASCADES_TURN) as *const u32).read_volatile() & 1 ^ 1;
        places.move_by(base + CASCADES + turn as usize * CASCADES_SIZE + CASCADES_PLACE, delta);
        let sun = ((base + SUN) as *const usize).read_volatile();
        if sun >= LOWEST {
            places.move_by(sun + RAYS_CONSTANTS + viewport * RAYS_CONSTANTS_SIZE + RAYS_MOVED, more);
        }
    }
    static TIMES: AtomicU32 = AtomicU32::new(0);
    if TIMES.fetch_add(1, Ordering::Relaxed) % 1200 == 200 {
        let was: Vec<_> = places.0.iter().map(|p| p.1).collect();
        log(&format!("light: the sun's shadow maps were looked up from, and the camera moved by: {was:.3?}; the right eye adds {delta:.3?} and {more:.4?}"));
    }
    places
}

impl Places {
    unsafe fn move_by(&mut self, at: usize, delta: [f32; 3]) {
        // SAFETY: by the caller, three numbers.
        unsafe {
            let was = (at as *const [f32; 3]).read_unaligned();
            if was.iter().all(|v| v.is_finite()) {
                let now = std::array::from_fn(|i| was[i] + delta[i]);
                (at as *mut [f32; 3]).write_unaligned(now);
                self.0.push((at, was, now));
            }
        }
    }
}

impl Drop for Places {
    fn drop(&mut self) {
        for &(at, was, now) in &self.0 {
            let at = at as *mut [f32; 3];
            // SAFETY: as in `move_sun`, on the same thread. (What the title wrote in between stays.)
            unsafe {
                if at.read_unaligned() == now {
                    at.write_unaligned(was);
                }
            }
        }
    }
}

/// Places all of it but [`listen`]. If the title's code is not as it was, nothing changes.
///
/// # Safety
/// The title's image is at `base`, and [`twice::base`] says so already.
pub unsafe fn install(base: usize) -> Result<usize, String> {
    // SAFETY: inside the title's image.
    unsafe {
        let same = |(rva, code): (usize, [u8; 5])| ((base + rva) as *const [u8; 5]).read_unaligned() == code;
        let calls = PROBES.into_iter().chain(LAMPS).chain(CLEARS).chain([PROBE_BINDS, SHADOWS_SENT, SURFACES, BEFORE_LAMPS, DOORWAY, PLANES]).chain(BOUNCED);
        if let Some((rva, _)) = calls.into_iter().find(|&site| !same(site)) {
            return Err(format!("other code at title+{rva:#x}"));
        }
        let entries = |&&(rva, entry): &&(usize, &[u8])| std::slice::from_raw_parts((base + rva) as *const u8, entry.len()) != entry;
        if let Some((rva, _)) = EXPOSURE.iter().find(entries) {
            return Err(format!("other code at title+{rva:#x}"));
        }
        let (at, was, now) = REFLECTION_TURN;
        if !same((at, was)) {
            return Err(format!("other code at title+{at:#x}"));
        }
        let mut patches = vec![hook::bytes(base + at, now)];
        // Without recipes there are no tables to clear in place of the probes'.
        if LISTENS.load(Ordering::Acquire) {
            for site in PROBES {
                patches.push(hook::unless(base + site.0, &PROBES_DONE, callee(base, site))?);
            }
            for (rva, _) in CLEARS {
                patches.push(hook::call(base + rva, clear as *const () as usize)?);
            }
            patches.push(hook::call(base + PROBE_BINDS.0, probe_binds as *const () as usize)?);
        }
        for (rva, _) in LAMPS {
            patches.push(hook::call(base + rva, lamps as *const () as usize)?);
        }
        patches.push(hook::call(base + SHADOWS_SENT.0, shadows_sent as *const () as usize)?);
        patches.push(hook::call(base + SURFACES.0, surfaces as *const () as usize)?);
        patches.push(hook::call(base + BEFORE_LAMPS.0, before_lamps as *const () as usize)?);
        patches.push(hook::call(base + DOORWAY.0, doorway as *const () as usize)?);
        patches.push(hook::call(base + PLANES.0, planes as *const () as usize)?);
        for (rva, code) in BOUNCED {
            patches.push(hook::either(code[0], base + rva, bounced as *const () as usize)?);
        }
        let ours = [
            last_touches as *const () as usize,
            new_exposure as *const () as usize,
            read_back::<2> as *const () as usize,
            read_back::<3> as *const () as usize,
            average as *const () as usize,
        ];
        for (i, ours) in ours.into_iter().enumerate() {
            let (patch, was) = hook::function(base + EXPOSURE[i].0, ours)?;
            EXPOSURE_WAS[i].store(was, Ordering::Release);
            patches.push(patch);
        }
        hook::apply(&patches)?;
        KNOWN_CODE.store(true, Ordering::Release);
        Ok(patches.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, PAGE_READWRITE, VirtualAlloc};

    #[test]
    fn the_next_shadows_wait_for_the_pair() {
        let pair = Pair(Mutex::new(false), Condvar::new());
        let waited = |pair: &Pair| {
            let since = std::time::Instant::now();
            pair.wait();
            since.elapsed().as_millis()
        };
        assert!(waited(&pair) < 60, "no pair is drawn");
        pair.set(true);
        let over = AtomicBool::new(false);
        std::thread::scope(|s| {
            let waits = s.spawn(|| (waited(&pair), over.load(Ordering::SeqCst)));
            std::thread::sleep(Duration::from_millis(20));
            over.store(true, Ordering::SeqCst);
            pair.set(false);
            let (time, was_over) = waits.join().unwrap();
            assert!(was_over || time >= 79, "until the pair is over");
        });
        pair.set(true);
        assert!(waited(&pair) >= 79, "a pair that never ends");
    }

    /// The places against the player's own file, if `S3D_GAME` names it.
    #[test]
    fn the_places_are_the_games() {
        let Some(path) = std::env::var_os("S3D_GAME") else { return };
        let file = std::fs::read(path).unwrap();
        let at = |rva: usize| rva - 0x1000 + 0x400; // .text
        for (rva, entry) in MAKERS.into_iter().chain(EXPOSURE) {
            assert_eq!(&file[at(rva)..][..entry.len()], entry, "{rva:#x}");
        }
        for (rva, code) in PROBES.into_iter().chain(LAMPS).chain(CLEARS).chain([PROBE_BINDS, SHADOWS_SENT, SURFACES, BEFORE_LAMPS, DOORWAY, PLANES]).chain(BOUNCED) {
            assert_eq!(file[at(rva)..][..5], code, "{rva:#x}");
        }
        assert_eq!(&file[at(WRITTEN.0)..][..WRITTEN.1.len()], WRITTEN.1);
        assert_eq!(&file[at(WRITE_BACK.0)..][..WRITE_BACK.1.len()], WRITE_BACK.1);
        // `mov [what the card draws them with], rax`, four numbers from a constant to there, and the constant.
        assert_eq!(file[at(0x035C_773F)..][..3], [0x48, 0x89, 0x05]);
        assert_eq!(file[at(0x035C_7742)..][..4], ((WINDOWS_DRAWN - 0x035C_7746) as u32).to_le_bytes());
        assert_eq!(file[0x05F4_377C - 0x1200..][..4], NO_WINDOW[0].to_le_bytes()); // .rdata
        // The sets' numbers are written with these two, and kept at this place of a set; and the list that is counted.
        for (rva, code, place) in [
            (0x035D_3949, &[0x8B, 0x05][..], ROOM_CORNERS[0]),
            (0x035D_3970, &[0x8B, 0x05], ROOM_CORNERS[1]),
            (0x035D_4EB0, &[0x48, 0x8B, 0x05], ROOMS),
        ] {
            assert_eq!(&file[at(rva)..][..code.len()], code, "{rva:#x}");
            let after = rva + code.len() + 4;
            assert_eq!(file[at(after - 4)..][..4], (place.wrapping_sub(after) as u32).to_le_bytes(), "{rva:#x}");
        }
        assert_eq!(file[at(0x035D_39D6)..][..5], [0x4C, 0x89, 0x64, 0xC2, ROOM_NUMBERS as u8]);
        let (turn, was, now) = REFLECTION_TURN;
        assert_eq!((file[at(turn) - 1], &file[at(turn)..][..5]), (0x8B, &was[..]));
        let place = |code: [u8; 5]| (turn + 5).wrapping_add_signed(i32::from_le_bytes(code[1..].try_into().unwrap()) as isize);
        assert_eq!((place(was), place(now)), (0x0A94_37AC, 0x0876_E1F0));
        assert!(LAMPS.into_iter().all(|site| callee(0, site) == 0x0525_C1F0));
        // The function they call, from a thread that records no list: it goes through the offset's last
        // number in each of the six threads' constants, up to the seventh.
        let send = &file[at(0x0525_C48B)..at(0x0525_C588)];
        let has = |code: &[u8]| send.windows(code.len()).any(|w| w == code);
        // Where each of the title's six recording threads keeps its lighting constants, and in them that offset.
        const LIGHTING: usize = 0x08FC_AEC0;
        const LIGHTING_SIZE: usize = 0x7FC;
        const LIGHTING_OFFSET: usize = 0xDC;
        let last = LIGHTING_OFFSET + 8;
        assert!(has(&[&[0x41, 0xBF], &(last as u32).to_le_bytes()[..]].concat()), "mov r15d, the offset's last number");
        assert!(has(&[&[0x49, 0x81, 0xC7], &(LIGHTING_SIZE as u32).to_le_bytes()[..]].concat()), "add r15, the size");
        assert!(has(&[&[0x49, 0x81, 0xFF], &((6 * LIGHTING_SIZE + last) as u32).to_le_bytes()[..]].concat()), "cmp r15, the seventh");
        let table = 0x0525_C4AA_usize; // behind `lea r12, [the constants]`
        let to = i32::from_le_bytes(file[at(table) - 4..][..4].try_into().unwrap());
        assert_eq!(table.wrapping_add_signed(to as isize), LIGHTING);
        assert!(CLEARS.into_iter().all(|site| callee(0, site) == 0x0358_8FB0));
        assert!(BOUNCED.into_iter().all(|site| callee(0, site) == 0x0525_CB20));
        assert_eq!(callee(0, PROBE_BINDS), 0x0358_9E60);
        assert_eq!(callee(0, SHADOWS_SENT), 0x0020_4980);
        assert_eq!(file[at(0x0020_49C1)..][..4], 0x3740_u32.to_le_bytes(), "the table's size, all of which it copies at once");
        // The end of the mirror map's list calls the same four functions, with 4 and with (1, 0).
        let ends = [(0x0107_D00A, LAMP_EXPOSURE), (0x0107_D017, LAMP_BEGIN), (0x0107_D023, LAMP_COMPUTE), (0x0107_D02B, LAMP_END)];
        for (rva, to) in ends {
            assert_eq!(callee(0, (rva, file[at(rva)..][..5].try_into().unwrap())), to, "{rva:#x}");
        }
        // Where the title puts that list's function in: `lea rcx, [MIRROR_MAP]`. It is a jump to the one above.
        assert_eq!(file[at(0x0079_8EEA)..][..3], [0x48, 0x8D, 0x0D]);
        let place = |rva: usize| (rva + 4).wrapping_add_signed(i32::from_le_bytes(file[at(rva)..][..4].try_into().unwrap()) as isize);
        assert_eq!((place(0x0079_8EED), file[at(MIRROR_MAP.1)], place(MIRROR_MAP.1 + 1)), (MIRROR_MAP.1, 0xE9, 0x0107_CBC0));
        mirrors([(17, 1), MIRROR_MAP].into_iter());
        assert!(MIRRORS_DRAWN.load(Ordering::Acquire));
        mirrors([(17, 1), (18, 0x032B_10F0)].into_iter());
        assert!(!MIRRORS_DRAWN.load(Ordering::Acquire));
    }

    static WRITTEN_BACK: Mutex<(usize, usize)> = Mutex::new((0, 0));
    extern "system" fn write_back(at: usize, bytes: usize) {
        *locked(&WRITTEN_BACK) = (at, bytes);
    }

    #[test]
    fn far_windows_are_counted_from_nought_for_each_eye() {
        let mut drawn = [4u32, 37, 0, 0, 9];
        let at = drawn.as_mut_ptr();
        // SAFETY: memory of this test's: an image with these places and a jump to `write_back`, and the five numbers.
        unsafe {
            let base = VirtualAlloc(None, 0x0900_0000, MEM_RESERVE | MEM_COMMIT, PAGE_EXECUTE_READWRITE) as usize;
            let to = (write_back as *const () as usize).to_le_bytes();
            let jump = [&[0x48, 0xB8][..], &to, &[0xFF, 0xE0]].concat();
            std::ptr::copy_nonoverlapping(jump.as_ptr(), (base + WRITE_BACK.0) as *mut u8, jump.len());
            count_windows(base);
            ((base + WINDOWS_DRAWN) as *mut usize).write(at as usize);
            count_windows(base);
            assert_eq!(at.add(1).read_volatile(), 37, "a tick without any keeps an old place, which is another's now");
            ((base + WINDOWS) as *mut u32).write(12);
            count_windows(base);
            assert_eq!((at as *const [u32; 5]).read_volatile(), [4, 0, 0, 0, 9]);
            assert_eq!(*locked(&WRITTEN_BACK), (at as usize, 16));
            at.write_volatile(5);
            at.add(1).write_volatile(37);
            count_windows(base);
            assert_eq!(at.add(1).read_volatile(), 37, "something else lies there");
        }
    }

    #[test]
    fn windows_with_rooms_are_counted_from_nought_for_each_eye() {
        // Two sets with numbers of their own, one that is not ready, and one whose numbers are something else.
        let mut numbers = [[6u32, 982, 0, 0, 0, 30, 982, 0, 0, 0], [6, 216, 0, 0, 0, 30, 216, 0, 0, 0], [7, 5, 0, 0, 0, 30, 5, 0, 0, 0]];
        let mut sets = [[0usize; 9]; 4];
        for (set, numbers) in [0, 1, 3].into_iter().zip(&mut numbers) {
            sets[set][4] = numbers.as_mut_ptr() as usize;
        }
        let list = (4u32, 4u32, sets.as_ptr() as usize);
        // SAFETY: memory of this test's: an image with these places and a function that only returns.
        unsafe {
            let base = VirtualAlloc(None, 0x0900_0000, MEM_RESERVE | MEM_COMMIT, PAGE_EXECUTE_READWRITE) as usize;
            ((base + WRITE_BACK.0) as *mut u8).write(0xC3);
            count_rooms(base);
            ((base + ROOMS) as *mut usize).write(&raw const list as usize);
            for (at, corners) in ROOM_CORNERS.into_iter().zip([6u32, 30]) {
                ((base + at) as *mut u32).write(corners);
            }
            count_rooms(base);
        }
        let numbers = std::hint::black_box(&numbers);
        assert_eq!(numbers[0], [6, 0, 0, 0, 0, 30, 0, 0, 0, 0]);
        assert_eq!(numbers[1], numbers[0]);
        assert_eq!(numbers[2], [7, 5, 0, 0, 0, 30, 5, 0, 0, 0], "something else lies there");
    }

    /// What a runner does as the title says that it is through with writing: it copies the bytes to the card.
    static ON_CARD: Mutex<Vec<u8>> = Mutex::new(Vec::new());
    extern "system" fn written(lock: usize) -> usize {
        // SAFETY: the record that `move_planes` made, of the memory and the buffer below.
        unsafe {
            let words = (lock as *const [usize; 8]).read();
            let (count, stride) = (((words[6] + 8) as *const u32).read(), ((words[6] + 12) as *const u16).read());
            assert_eq!((words[2], words[7] >> 32), (0, 2), "nothing to give back, and written to");
            *locked(&ON_CARD) = std::slice::from_raw_parts(words[0] as *const u8, count as usize * usize::from(stride)).to_vec();
        }
        0
    }

    #[test]
    fn planes_move_once_and_empty_ones_stay() {
        let sent: Vec<u8> = [5.0f32, 6.0, 7.0, 8.0, 9.0, 0.0, 0.0, 0.0, -4.0, -5.0].iter().flat_map(|n| n.to_le_bytes()).collect();
        let mut card = [0f32; 11];
        let place = card.as_mut_ptr() as usize;
        *locked(&PLANES_SENT) = (place, sent);
        // The title's three buffers for them, of which the second is this tick's, of two planes.
        let buffer = |at: usize| [0usize, 2 | 20 << 32, 0, 0, 0, 0, 0, at];
        let buffers = [buffer(place + 400), buffer(place), buffer(0)];
        let ring = buffers.each_ref().map(|b| b.as_ptr() as usize);
        // SAFETY: memory of this test's: an image with that pointer and with a jump to `written`, and room for two planes.
        unsafe {
            let base = VirtualAlloc(None, 0x0900_0000, MEM_RESERVE | MEM_COMMIT, PAGE_EXECUTE_READWRITE) as usize;
            ((base + PLANES_RING) as *mut usize).write(ring.as_ptr() as usize);
            let to = (written as *const () as usize).to_le_bytes();
            let jump = [&[0x48, 0xB8][..], &to, &[0xFF, 0xE0]].concat();
            std::ptr::copy_nonoverlapping(jump.as_ptr(), (base + WRITTEN.0) as *mut u8, jump.len());
            for _ in 0..2 {
                move_planes(base, [1.0, 0.0, -2.0]);
            }
        }
        let numbers = |bytes: &[u8]| bytes.chunks_exact(4).map(|n| f32::from_le_bytes(n.try_into().unwrap())).collect::<Vec<_>>();
        assert_eq!(numbers(&locked(&ON_CARD)), card[..10], "the runner copied what is there now");
        assert_eq!(card, [4.0, 6.0, 9.0, 8.0, 9.0, 0.0, 0.0, 0.0, -4.0, -5.0, 0.0]);
    }

    #[test]
    fn the_suns_places_move_for_the_right_eye_only() {
        // An image of noughts, with a sun.
        let mut image = vec![0u64; 0x08FD_D000 / 8];
        let mut sun = vec![0f32; 0x3E0 / 4];
        let base = image.as_mut_ptr() as usize;
        let moved = sun.as_mut_ptr() as usize + 0x60 + 240 * 2 + 0x30;
        let number = |at: usize| at as *mut [f32; 3];
        // SAFETY: memory of this test's.
        unsafe {
            ((base + SUN) as *mut usize).write(sun.as_mut_ptr() as usize);
            number(moved).write([1.0, 2.0, 3.0]);
            let blocks = [0, 1].map(|turn| base + 0x084D_C9C0 + turn * 0x3360 + 0x2F80);
            let places = move_sun(base, 2, [0.5, 0.0, 0.25], [0.0, 1.0, 0.0]);
            assert_eq!(blocks.map(|at| number(at).read()), [[0.0; 3], [0.5, 0.0, 0.25]], "the other than the turn");
            assert_eq!(number(moved).read(), [1.0, 3.0, 3.0]);
            drop(places);
            assert_eq!((number(blocks[1]).read(), number(moved).read()), ([0.0; 3], [1.0, 2.0, 3.0]));
            let ways = MOVED.map(|at| number(base + at));
            let places = move_way(base, [0.0, 1.0, 0.0]);
            assert_eq!(ways.map(|at| at.read()), [[0.0, 1.0, 0.0]; 2]);
            ways[1].write([7.0; 3]); // the title's next tick
            drop(places);
            assert_eq!(ways.map(|at| at.read()), [[0.0; 3], [7.0; 3]]);
        }
    }

    #[test]
    fn no_pointer_is_named_twice() {
        let mut all: Vec<usize> = POINTERS.iter().flat_map(|&(rva, count)| (0..count).map(move |i| rva + i * 8)).collect();
        let count = all.len();
        all.sort_unstable();
        all.dedup();
        assert_eq!((all.len(), all.iter().all(|at| at % 8 == 0)), (count, true));
        assert!(NOTES.iter().all(|&(rva, bytes)| all.iter().all(|at| !(rva..rva + bytes).contains(at))));
    }

    #[test]
    fn what_cannot_be_read_is_not_read() {
        let number_here = 7u32;
        assert_eq!(number(&raw const number_here as usize), Some(7));
        assert_eq!((number(0), number(LOWEST + 1)), (None, None));
    }

    // A title of the test's own: things are numbers of 32 bytes, a target's second one is its texture.
    fn thing(of: usize) -> usize {
        Box::leak(Box::new([of, 0, 0, 0])).as_ptr() as usize
    }
    #[rustfmt::skip]
    extern "system" fn new_target(_: usize, _: usize, _: usize, _: usize, _: usize, _: usize, g: usize, last: usize) -> usize {
        Box::leak(Box::new([g + number(last).unwrap() as usize, thing(0), 0, 0])).as_ptr() as usize
    }
    #[rustfmt::skip]
    extern "system" fn new_buffer(count: usize, stride: usize, _: usize, first: usize, _: usize, _: usize, _: usize, _: usize, _: usize) -> usize {
        // As the title's own: its memory was used before, and only what `first` names is copied there.
        let memory = Box::leak(vec![0xCD_u8; count * stride].into_boxed_slice());
        if first != 0 {
            // SAFETY: what `right_eye` gave: where the bytes are, and how many.
            unsafe {
                let [from, bytes] = (first as *const [usize; 2]).read();
                std::ptr::copy_nonoverlapping(from as *const u8, memory.as_mut_ptr(), bytes);
            }
        }
        let made = thing(count);
        // SAFETY: four numbers of this test's.
        unsafe { (made as *mut usize).add(3).write(memory.as_ptr() as usize) };
        made
    }
    extern "system" fn new_view(of: usize, _: usize, _: usize) -> usize {
        thing(of)
    }

    #[test]
    fn the_right_eye_gets_its_own_and_the_left_one_gets_all_back() {
        // SAFETY: memory and functions of this test's.
        unsafe {
            let base = VirtualAlloc(None, 0x0B00_0000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) as usize;
            let word = |rva: usize| (base + rva) as *mut usize;
            for (i, maker) in MAKE.iter().enumerate() {
                let new = [new_target as *const () as usize, 0, new_buffer as *const () as usize, 0].get(i).copied();
                maker.store(new.unwrap_or(new_view as *const () as usize), Ordering::Release);
            }
            LISTENS.store(true, Ordering::Release);
            let last = 5u32;
            let picture = target(7, &raw const last as usize, 0, 0, 0, 0, 100, &raw const last as usize);
            let picture_view = view::<0>(texture_of(picture), 0, 0);
            let list = buffer(9, 40, 0, 0, 0, 0, 0, 0, 0);
            let list_view = view::<3>(list, 0, 0);
            let places = [0x0876_A1F0, 0x0876_A200, 0x0876_A4B0, 0x0876_A4B8];
            for (place, thing) in places.into_iter().zip([picture, picture_view, list, list_view]) {
                word(place).write(thing);
            }
            word(0x0876_A210).write(thing(1)); // nobody knows how it was made
            let (camera, table, counter) = (0x0876_A820, LAMP_TABLE, COUNTERS[0].0);
            word(camera).write(11);
            word(table).write(21);
            word(counter).write(0);
            let all = || std::slice::from_raw_parts((base + 0x0800_0000) as *const u8, 0x0100_0000).to_vec();
            let before = all();

            let held = right_eye(base).unwrap();
            let now = places.map(|place| word(place).read());
            assert!(now.iter().zip([picture, picture_view, list, list_view]).all(|(a, b)| *a != b));
            assert_eq!((now[0] as *const usize).read(), 105);
            assert_eq!((now[1] as *const usize).read(), texture_of(now[0]));
            assert_eq!((now[3] as *const usize).read(), now[2]);
            let memory = (now[2] as *const usize).add(3).read() as *const u8;
            assert_eq!(std::slice::from_raw_parts(memory, 9 * 40), [0; 9 * 40], "no leavings of what lay there before");
            assert_eq!((word(camera).read(), word(table).read(), word(counter).read()), (11, 0, 7));
            word(camera).write(12); // what the right eye notes
            word(table).write(22);
            word(counter).write(0);
            drop(held);
            assert!(before == all());

            let held = right_eye(base).unwrap();
            assert_eq!(places.map(|place| word(place).read()), now);
            assert_eq!((word(camera).read(), word(table).read()), (12, 22));
            let new = buffer(3, 4, 0, 0, 0, 0, 0, 0, 0);
            word(places[2]).write(new); // the title makes one anew in between
            drop(held);
            assert_eq!((word(places[2]).read(), word(places[0]).read()), (new, picture));

            forget();
            let held = right_eye(base).unwrap();
            assert_eq!((word(camera).read(), word(table).read()), (11, 22));
            drop(held);
        }
    }
}
