//! Both eyes from one tick of the game.
//!
//! The tick makes one frame of draw lists, seen from the left eye. The render thread runs them as
//! always, waits for the present, then puts the same lists into the title's ring again and runs
//! them with the camera moved to the right eye. The game does not wait for an eye, so nothing of
//! it is held or gets a step of zero.
//!
//! Lists whose result is the same for both eyes (shadow maps, the scene for rays, simulations) run
//! in the first pass only. What the title culled for the left eye alone is missing at the right
//! edge of the right one.
//!
//! The title's places and the order of the second run are those that VI-vr-port found
//! (`crates/vi-vr-proxy/src/stereo_hooks.rs`, GPL-3.0-or-later).

use std::cell::{Cell, UnsafeCell};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Mutex, RwLock};
use std::time::{Duration, Instant};

use crate::{hook, light, log, moment, scene, screen};

/// Where the title's image lies; 0: not found yet.
static BASE: AtomicUsize = AtomicUsize::new(0);
/// Where the title's block lies in the thread's array of blocks.
static BLOCK: AtomicUsize = AtomicUsize::new(0);
/// Set once all hooks are in place, and cleared after too many failures.
static READY: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy)]
struct Code5 {
    name: &'static str,
    rva: usize,
    expected: [u8; 5],
}

/// The title's own block of this thread.
fn title_block() -> usize {
    // SAFETY: the thread's array of blocks. A thread that runs the title's code has the title's one.
    unsafe {
        let array: usize;
        std::arch::asm!("mov {}, gs:[0x58]", out(reg) array, options(nostack, readonly, preserves_flags));
        ((array + BLOCK.load(Ordering::Relaxed)) as *const usize).read()
    }
}

/// The draw list manager: a ring of lists, where the next one goes, the one that runs, how many wait.
const SLOTS: usize = 0x50;
const WRITE: usize = 0x450;
const READ: usize = 0x454;
const COUNT: usize = 0x458;
const RING: usize = 128;
/// In a list: what it waits for, its function, its kind.
const LIST_FUNCTION: usize = 0x08;
const LIST_KIND: usize = 0x1C;
/// The list a thread records, in the title's static block of the thread.
const THREAD_LIST: usize = 0x10E8;

/// The title's frame viewports and which of them the render thread draws with.
const VIEWPORTS: usize = 0x0A94_BBB0;
const VIEWPORT_DRAWN: usize = 0x0A21_0D14;
const VIEWPORT_SIZE: usize = 0x730;
/// In a viewport. Matrices have rows; a view has the camera's axes as columns. `REL_` ones and the
/// two `WORLD_` rows are relative to the camera whose place `CODE` holds.
const VIEW: usize = 0x40;
const CAMERA: usize = 0xC0;
const OLD_VIEW: usize = 0x140;
const OLD_CAMERA: usize = 0x1C0;
const WORLD_ROW: usize = 0x270;
const REL_VIEW: usize = 0x280;
const REL_PROJECTION: usize = 0x2C0;
const REL_CAMERA: usize = 0x300;
const OLD_WORLD_ROW: usize = 0x370;
const OLD_REL_VIEW: usize = 0x380;
const CODE: usize = 0x400;

/// The pause flags of the title: its menus, the player's, a menu's.
const PAUSES: [usize; 3] = [0x0984_8C01, 0x0ABB_E2E0, 0x0ABB_E2E1];
/// By context, the list whose constants were compared last: ones make the title send them again.
const CONSTANTS_SENT: usize = 0x075E_8F34;
/// The number of the frame in which the title last cleared the picture of wounds and stains. It clears that once
/// per frame, and both eyes are one frame: without a second time the right eye has the left eye's stains too.
const STAINS_CLEARED: usize = 0x0918_8BD8;
/// `cmp [STAINS_CLEARED], esi`
#[cfg(test)]
const STAINS_ASKED: (usize, [u8; 6]) = (0x00CF_030E, [0x39, 0x35, 0xC4, 0x88, 0x49, 0x08]);

/// `grcViewport`'s own rebuild of what it derives from its matrices.
const REBUILD_RVA: usize = 0x0543_2220;
const REBUILD_ENTRY: [u8; 7] = [0x48, 0x81, 0xEC, 0xB8, 0, 0, 0];
/// The call that runs the lists of a frame, on the render thread.
const RUN: Code5 = site("the draw loop's call", 0x023C_F4ED, [0xE8, 0xAE, 0x43, 0xFF, 0x01]);
/// The two calls that give a list back. (The function itself is one that the runners replace.)
const GIVE_BACK: [Code5; 2] = [
    site("give back 0", 0x043C_3FF7, [0xE8, 0x24, 0x1B, 0xAE, 0x00]),
    site("give back 1", 0x043C_4614, [0xE8, 0x07, 0x15, 0xAE, 0x00]),
];
/// The title's own load of its block: `mov rax, gs:[58h]`, or a runner's call in its place.
const BLOCK_LOAD: usize = 0x04EA_5B27;
/// The function that takes a list back. A runner that splits the lighting has a hook on it.
const FREE_LIST: usize = 0x04EA_5B20;
const FREE_LIST_ENTRY: [u8; 7] = [0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x20];
/// The title's device manager, there once the title runs.
const MANAGER: usize = 0x09C3_B740;
/// The size of the title's image.
const IMAGE_SIZE: u32 = 0x0B06_D000;

const UPLOAD_ENTRY: [u8; 19] =
    [0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x81, 0xEC, 0xF8, 0x02, 0, 0];
const UPLOAD_RVA: usize = 0x04FA_2DC0;
const COMPUTE_UPLOAD_RVA: usize = 0x052A_0AC0;
const SET_VIEWPORT_RVA: usize = 0x0500_3F30;
const SET_VIEWPORT_ENTRY: [u8; 8] = [0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x28];
const RAYS_RVA: usize = 0x04E6_C030;
const RAYS_ENTRY: [u8; 11] = [0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x30];
static UPLOAD: AtomicUsize = AtomicUsize::new(0);
static COMPUTE_UPLOAD: AtomicUsize = AtomicUsize::new(0);
static SET_VIEWPORT: AtomicUsize = AtomicUsize::new(0);
static RAYS: AtomicUsize = AtomicUsize::new(0);

/// The steps of the hair's simulation: once a tick.
const HAIR: [Code5; 8] = [
    site("hair 0", 0x0329_5CAC, [0xE8, 0x8F, 0xF6, 0x93, 0xFF]),
    site("hair 1", 0x0329_5CB4, [0xE8, 0x67, 0x08, 0x94, 0xFF]),
    site("hair 2", 0x0329_5CBC, [0xE8, 0xCF, 0x1D, 0x94, 0xFF]),
    site("hair 3", 0x0329_5CC4, [0xE8, 0x27, 0x24, 0x94, 0xFF]),
    site("hair 4", 0x0329_5CCC, [0xE8, 0xEF, 0x25, 0x94, 0xFF]),
    site("hair 5", 0x0329_5CD4, [0xE8, 0x57, 0x47, 0x94, 0xFF]),
    site("hair 6", 0x0329_5CDC, [0xE8, 0x5F, 0x48, 0x94, 0xFF]),
    site("hair 7", 0x0329_5CE4, [0xE8, 0x67, 0x49, 0x94, 0xFF]),
];
/// The strands of hair are placed relative to the camera the tick had: their viewport keeps its place.
const STRANDS: [Code5; 2] = [
    site("strands 0", 0x0119_1DE2, [0xE8, 0xF9, 0x20, 0xE7, 0x03]),
    site("strands 1", 0x0119_1E15, [0xE8, 0xC6, 0x20, 0xE7, 0x03]),
];
/// The count of frames by which the title lets go of what it deleted.
const LET_GO: Code5 = site("deleted things", 0x0224_6A44, [0xE8, 0x07, 0x66, 0xCB, 0x01]);

const fn site(name: &'static str, rva: usize, expected: [u8; 5]) -> Code5 {
    Code5 { name, rva, expected }
}

/// What the call at a site called.
fn callee(site: &Code5) -> usize {
    let [_, a, b, c, d] = site.expected;
    (BASE.load(Ordering::Acquire) + site.rva + 5).wrapping_add_signed(i32::from_le_bytes([a, b, c, d]) as isize)
}

/// Where the title's image lies, once the hooks are placed.
pub fn base() -> usize {
    BASE.load(Ordering::Acquire)
}

/// The left eye's place, from there to the right eye, and the viewport that is drawn with, while the
/// right eye is drawn.
pub fn right_eye_now(base: usize) -> Option<([f32; 3], [f32; 3], usize)> {
    let eye = right_eye()?;
    // SAFETY: the title's image is there while an eye is drawn.
    let index = unsafe { ((base + VIEWPORT_DRAWN) as *const i32).read_volatile() };
    let index = usize::try_from(index).ok().filter(|&i| i < 4)?;
    Some((eye.from, eye.delta, base + VIEWPORTS + index * VIEWPORT_SIZE))
}

/// The world's view of the eye that is drawn now, in a pair.
pub fn view_now() -> Option<Matrix> {
    let base = base();
    if base == 0 || screen::pass().is_none() {
        return None;
    }
    // SAFETY: the title's image is there while an eye is drawn.
    unsafe {
        let index = ((base + VIEWPORT_DRAWN) as *const i32).read_volatile();
        let index = usize::try_from(index).ok().filter(|&i| i < 4)?;
        Some(((base + VIEWPORTS + index * VIEWPORT_SIZE + VIEW) as *const Matrix).read_unaligned())
    }
}

use crate::given::Matrix;

/// The right eye of the frame that runs.
#[derive(Clone, Copy)]
struct Eye {
    /// The left eye's place, which the tick's camera has.
    from: [f32; 3],
    /// From there to the right eye, now and in the frame before.
    delta: [f32; 3],
    old_delta: [f32; 3],
    /// The scale of the main picture's projection.
    scale: [f32; 2],
}

/// Set while the second pass runs.
static EYE: RwLock<Option<Eye>> = RwLock::new(None);
/// The lists that the title gave back while its lists run twice.
static GIVEN_BACK: Mutex<Vec<usize>> = Mutex::new(Vec::new());
/// Viewports and constants moved to the right eye, for the log.
static MOVED: [AtomicU32; 2] = [const { AtomicU32::new(0) }; 2];

fn right_eye() -> Option<Eye> {
    if screen::pass() != Some(1) {
        return None;
    }
    *EYE.read().unwrap_or_else(|e| e.into_inner())
}

fn apart(a: [f32; 3], b: [f32; 3]) -> f32 {
    (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f32>().sqrt()
}

fn sum(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|i| a[i] + b[i])
}

fn less(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|i| a[i] - b[i])
}

/// The view of a camera moved by `delta`.
fn move_view(view: &mut Matrix, delta: [f32; 3]) {
    for column in 0..3 {
        view[3][column] -= (0..3).map(|i| delta[i] * view[i][column]).sum::<f32>();
    }
}

fn move_row(row: &mut [f32; 4], delta: [f32; 3]) {
    for i in 0..3 {
        row[i] += delta[i];
    }
}

/// A place as the title codes it: the rest in its square of 32 m, and which square.
fn decode(code: [u8; 16]) -> [f32; 3] {
    let number = |at: usize| f32::from_le_bytes([code[at], code[at + 1], code[at + 2], code[at + 3]]);
    let square = |at: usize| f32::from(i16::from_le_bytes([code[at], code[at + 1]])) * 32.0;
    [number(0) + square(12), number(4) + square(14), number(8)]
}

fn encode(place: [f32; 3]) -> [u8; 16] {
    let square = [place[0], place[1]].map(|v| (v / 32.0).floor());
    let mut code = [0; 16];
    code[0..4].copy_from_slice(&(place[0] - square[0] * 32.0).to_le_bytes());
    code[4..8].copy_from_slice(&(place[1] - square[1] * 32.0).to_le_bytes());
    code[8..12].copy_from_slice(&place[2].to_le_bytes());
    code[12..14].copy_from_slice(&(square[0] as i16).to_le_bytes());
    code[14..16].copy_from_slice(&(square[1] as i16).to_le_bytes());
    code
}

fn perspective(p: &Matrix) -> bool {
    (p[2][3] + 1.0).abs() < 0.05 && p[0][0] > 0.1 && p[1][1] > 0.1
}

#[derive(Clone, Copy)]
#[repr(C, align(64))]
pub struct Viewport([u8; VIEWPORT_SIZE]);

impl Viewport {
    /// # Safety
    /// `at` is a viewport of the title's.
    unsafe fn read(at: usize) -> Self {
        Self(unsafe { (at as *const [u8; VIEWPORT_SIZE]).read_unaligned() })
    }

    fn get<T: Copy>(&self, at: usize) -> T {
        assert!(at + size_of::<T>() <= VIEWPORT_SIZE);
        // SAFETY: inside the bytes; only used for arrays of numbers.
        unsafe { self.0.as_ptr().add(at).cast::<T>().read_unaligned() }
    }

    fn edit<T: Copy>(&mut self, at: usize, change: impl FnOnce(&mut T)) {
        let mut value = self.get::<T>(at);
        change(&mut value);
        // SAFETY: as in `get`.
        unsafe { self.0.as_mut_ptr().add(at).cast::<T>().write_unaligned(value) };
    }

    fn place(&self) -> [f32; 3] {
        self.get(CAMERA + 48)
    }

    /// Whether this is the main picture's camera, at the left eye or already at the right one.
    fn is_main(&self, eye: &Eye) -> bool {
        let p: Matrix = self.get(REL_PROJECTION);
        perspective(&p)
            && (p[0][0] - eye.scale[0]).abs() < 0.08
            && (p[1][1] - eye.scale[1]).abs() < 0.08
            && (apart(self.place(), eye.from) < 0.5 || eye.reached(self.place()))
    }

    /// To the right eye, which becomes the place that the relative matrices are relative to.
    /// [`REBUILD`] has to run after it.
    fn move_to(&mut self, eye: &Eye) {
        self.edit(VIEW, |m| move_view(m, eye.delta));
        self.edit(CAMERA + 48, |row| move_row(row, eye.delta));
        self.edit(OLD_VIEW, |m| move_view(m, eye.old_delta));
        self.edit(OLD_CAMERA + 48, |row| move_row(row, eye.old_delta));
        self.edit(OLD_REL_VIEW, |m| move_view(m, less(eye.old_delta, eye.delta)));
        let back = eye.delta.map(|d| -d);
        self.edit(WORLD_ROW, |row| move_row(row, back));
        self.edit(OLD_WORLD_ROW, |row| move_row(row, back));
        self.edit(CODE, |code| *code = encode(eye.place()));
    }

    /// Makes the relative matrices of a moved viewport relative to the left eye's place again.
    fn keep_place(&mut self, eye: &Eye) {
        self.edit(REL_VIEW, |m| move_view(m, eye.delta));
        self.edit(REL_CAMERA + 48, |row| move_row(row, eye.delta));
        self.edit(OLD_REL_VIEW, |m| move_view(m, eye.delta));
        self.edit(WORLD_ROW, |row| move_row(row, eye.delta));
        self.edit(OLD_WORLD_ROW, |row| move_row(row, eye.delta));
        self.edit(CODE, |code| *code = encode(eye.from));
    }

    /// The title's own rebuild, on this copy.
    ///
    /// # Safety
    /// The title's image is mapped and [`REBUILD`] was compared.
    unsafe fn rebuild(&mut self) {
        let rebuild: extern "system" fn(*mut u8) = unsafe { std::mem::transmute(BASE.load(Ordering::Acquire) + REBUILD_RVA) };
        rebuild(self.0.as_mut_ptr());
    }
}

impl Eye {
    fn place(&self) -> [f32; 3] {
        sum(self.from, self.delta)
    }

    fn reached(&self, place: [f32; 3]) -> bool {
        apart(place, self.place()) < 0.005
    }
}

/// A copy of the viewport at `vp` for the right eye, or `None`: it is right as it is.
///
/// # Safety
/// `vp` is null or a viewport of the title's.
pub unsafe fn for_right_eye(vp: usize, strands: bool) -> Option<Viewport> {
    if vp < 0x1_0000 {
        return None;
    }
    let eye = right_eye()?;
    let mut copy = unsafe { Viewport::read(vp) };
    if !copy.is_main(&eye) {
        return None;
    }
    let reached = eye.reached(copy.place());
    if reached && (!strands || copy.get::<[u8; 16]>(CODE) == encode(eye.from)) {
        return None;
    }
    if !reached {
        copy.move_to(&eye);
    }
    if strands {
        copy.keep_place(&eye);
    }
    unsafe { copy.rebuild() };
    MOVED[0].fetch_add(1, Ordering::Relaxed);
    Some(copy)
}

thread_local! {
    static FOR_STRANDS: Cell<bool> = const { Cell::new(false) };
    /// The viewports a thread was given: the title keeps their address and goes back to earlier ones.
    static GIVEN: UnsafeCell<(usize, Vec<Viewport>)> = const { UnsafeCell::new((0, Vec::new())) };
}
const GIVEN_KEPT: usize = 16;

/// In place of `grcViewport::SetCurrent(vp, upload)`.
extern "system" fn set_viewport(vp: usize, upload: u8) -> usize {
    // SAFETY: the function as it was; it was called with these.
    let original: extern "system" fn(usize, u8) -> usize = unsafe { std::mem::transmute(SET_VIEWPORT.load(Ordering::Acquire)) };
    // SAFETY: the title's viewport.
    let Some(copy) = (unsafe { for_right_eye(vp, FOR_STRANDS.with(Cell::get)) }) else {
        return original(vp, upload);
    };
    let given = GIVEN.with(|given| {
        // SAFETY: only here, on this thread, and nothing in this block comes back here.
        let (next, kept) = unsafe { &mut *given.get() };
        if kept.is_empty() {
            kept.resize(GIVEN_KEPT, copy);
        }
        *next = (*next + 1) % GIVEN_KEPT;
        kept[*next] = copy;
        (&raw const kept[*next]) as usize
    });
    original(given, upload)
}

/// In place of the title's `ComputeDeferredProjParams`: from the screen to the world.
extern "system" fn rays(a: usize, x: usize, y: usize, z: usize, vp: usize) -> usize {
    // SAFETY: as in `set_viewport`.
    let original: extern "system" fn(usize, usize, usize, usize, usize) -> usize =
        unsafe { std::mem::transmute(RAYS.load(Ordering::Acquire)) };
    match unsafe { for_right_eye(vp, false) } {
        Some(copy) => original(a, x, y, z, (&raw const copy) as usize),
        None => original(a, x, y, z, vp),
    }
}

/// The constants a view has: relative view, projection, relative camera, a place we do not touch,
/// the relative view and the projection of the frame before.
#[repr(C, align(64))]
#[derive(Clone, Copy)]
struct Constants([Matrix; 6]);
#[repr(C, align(16))]
struct Code([u8; 16]);

/// The kinds of list that draw things placed relative to the tick's camera.
fn is_scene(kind: u32) -> bool {
    matches!(kind, 9 | 10 | 12 | 13 | 14 | 35 | 65..=82)
}

/// The kinds of list that both eyes share: they run in the first pass only.
fn is_shared(kind: u32, function: usize) -> bool {
    matches!(
        kind,
        3 | 4 | 6 | 7 | 8 | 17..=19 | 21..=26 | 29 | 33 | 34 | 37 | 41 | 42 | 44 | 45 | 78 | 83..=90
    ) || kind == 36 && function == 0x0044_13B0
}

/// The kind of the list this thread records.
fn recorded_kind() -> Option<u32> {
    // SAFETY: a thread that runs the title's code has the title's block; the list lives until the
    // title or this module clears the place.
    unsafe {
        let list = ((title_block() + THREAD_LIST) as *const usize).read();
        (list != 0).then(|| ((list + LIST_KIND) as *const u32).read())
    }
}

/// `constants` and `code` for the right eye, or `None`: they are right as they are.
fn constants_for(eye: &Eye, constants: &Constants, code: [u8; 16], scene: bool) -> Option<(Constants, [u8; 16])> {
    let at = decode(code);
    if apart(at, eye.from) >= 0.5 || eye.reached(at) {
        return None;
    }
    let mut m = *constants;
    let code = if scene { code } else { encode(eye.place()) };
    if !perspective(&m.0[1]) {
        return (!scene).then_some((m, code));
    }
    let [x, y, z, _] = m.0[2][3];
    if apart([x, y, z], eye.delta) < 0.002 {
        return None; // the strands' viewport
    }
    if scene {
        move_view(&mut m.0[0], eye.delta);
        move_row(&mut m.0[2][3], eye.delta);
        move_view(&mut m.0[4], eye.old_delta);
    } else {
        move_view(&mut m.0[4], less(eye.old_delta, eye.delta));
    }
    Some((m, code))
}

/// In place of both of the title's `UploadGlobalMatricesCore`.
fn upload_for(original: &AtomicUsize, context: usize, world: usize, constants: usize, code: usize) -> usize {
    // SAFETY: as in `set_viewport`.
    let original: extern "system" fn(usize, usize, usize, usize) -> usize =
        unsafe { std::mem::transmute(original.load(Ordering::Acquire)) };
    if constants >= 0x1_0000 && code >= 0x1_0000 && let Some(eye) = right_eye() {
        // SAFETY: what the title's function reads.
        let (given, place) = unsafe { ((constants as *const [Matrix; 6]).read_unaligned(), (code as *const [u8; 16]).read_unaligned()) };
        let scene = recorded_kind().is_some_and(is_scene);
        if let Some((moved, place)) = constants_for(&eye, &Constants(given), place, scene) {
            MOVED[1].fetch_add(1, Ordering::Relaxed);
            let place = Code(place);
            return original(context, world, (&raw const moved) as usize, (&raw const place) as usize);
        }
    }
    original(context, world, constants, code)
}

extern "system" fn upload(context: usize, world: usize, constants: usize, code: usize) -> usize {
    upload_for(&UPLOAD, context, world, constants, code)
}

extern "system" fn compute_upload(context: usize, world: usize, constants: usize, code: usize) -> usize {
    upload_for(&COMPUTE_UPLOAD, context, world, constants, code)
}

extern "system" fn hair<const N: usize>(a: usize) -> usize {
    if screen::pass() == Some(1) {
        return 0;
    }
    // SAFETY: what the title calls here, with what it gave.
    let step: extern "system" fn(usize) -> usize = unsafe { std::mem::transmute(callee(&HAIR[N])) };
    step(a)
}

extern "system" fn strands<const N: usize>(vp: usize) -> usize {
    // SAFETY: as in `hair`.
    let set: extern "system" fn(usize) -> usize = unsafe { std::mem::transmute(callee(&STRANDS[N])) };
    FOR_STRANDS.with(|on| on.set(true));
    let result = set(vp);
    FOR_STRANDS.with(|on| on.set(false));
    result
}

extern "system" fn let_go() -> usize {
    if screen::pass() == Some(0) {
        return 0;
    }
    // SAFETY: as in `hair`.
    let original: extern "system" fn() -> usize = unsafe { std::mem::transmute(callee(&LET_GO)) };
    original()
}

/// In place of the title's `FreeDrawList(manager, list)`: a list that will run again, or did, goes
/// back when both passes are done.
extern "system" fn give_back(manager: usize, list: usize) -> u64 {
    if screen::pass().is_some() {
        let mut given = GIVEN_BACK.lock().unwrap_or_else(|e| e.into_inner());
        if !given.contains(&list) {
            given.push(list);
        }
        drop(given);
        // SAFETY: what the function does itself.
        unsafe { ((title_block() + THREAD_LIST) as *mut usize).write(0) };
        return 0;
    }
    give_back_now(manager, list)
}

fn give_back_now(manager: usize, list: usize) -> u64 {
    // SAFETY: what the title calls there, which can be a runner's by now.
    let original: extern "system" fn(usize, usize) -> u64 = unsafe { std::mem::transmute(callee(&GIVE_BACK[0])) };
    original(manager, list)
}

unsafe fn word(at: usize) -> *mut u32 {
    at as *mut u32
}

unsafe fn slot(manager: usize, index: usize) -> *mut usize {
    (manager + SLOTS + index % RING * 8) as *mut usize
}

/// The lists that ran since the ring's reading place was `start`.
///
/// # Safety
/// `manager` is the title's, on its render thread, after its lists ran.
unsafe fn ran(manager: usize, start: usize) -> Vec<usize> {
    let end = unsafe { word(manager + READ).read_volatile() } as usize;
    (1..RING).map(|i| (start + i) % RING).take_while(|&i| i != end).map(|i| unsafe { slot(manager, i).read_volatile() }).take_while(|&list| list != 0).collect()
}

/// The two lists that the runners cut into parts for more threads: the lighting (kind 1) and the last scene part (kind 11).
const CUT: [usize; 2] = [0x015B_4AA0, 0x0125_8AD0];
/// The runner cuts lists: some set that up before they load any add-on, too early for [`crate::LIGHT_PARTS`].
static CUTS: AtomicBool = AtomicBool::new(false);

extern "system" fn uncut<const I: usize>(this: usize, b: usize, c: usize, d: usize) -> u64 {
    // SAFETY: the title's function of that list, with what it was given.
    let own: extern "system" fn(usize, usize, usize, usize) -> u64 = unsafe { std::mem::transmute(BASE.load(Ordering::Relaxed) + CUT[I]) };
    own(this, b, c, d)
}

/// Lets the runner leave the waiting lists whole: it knows the ones to cut by their function's address, so they get
/// another way to it. Its parts wait for each other by flags for one pass, and a second pass stops the game for good.
///
/// # Safety
/// On the title's render thread before the lists run; `manager` is the title's.
unsafe fn keep_whole(base: usize, manager: usize) {
    let ways = [uncut::<0> as *const () as usize, uncut::<1> as *const () as usize];
    unsafe {
        let [read, count] = [READ, COUNT].map(|at| word(manager + at).read_volatile() as usize);
        for i in 1..=count.min(RING) {
            let list = slot(manager, read + i).read_volatile();
            if list == 0 {
                continue;
            }
            let function = (list + LIST_FUNCTION) as *mut usize;
            if let Some(i) = CUT.iter().position(|&own| function.read() == base + own) {
                function.write(ways[i]);
            }
        }
    }
}

/// Puts `lists` into the empty ring, does `run`, and leaves the ring and the lists as they were.
///
/// # Safety
/// As [`ran`]; the lists were not given back yet.
unsafe fn again(manager: usize, lists: &[usize], run: impl FnOnce()) {
    unsafe {
        let [write, read, count] = [WRITE, READ, COUNT].map(|at| word(manager + at));
        let kept = [write, read, count].map(|at| at.read_volatile());
        let from = kept[1] as usize + 1;
        // What a list waits for came already.
        let waits: Vec<_> = lists.iter().map(|&list| (list as *mut usize).replace(0)).collect();
        let slots: Vec<_> =
            lists.iter().copied().chain([0]).enumerate().map(|(i, list)| slot(manager, from + i).replace(list)).collect();
        write.write_volatile(((from + lists.len()) % RING) as u32);
        count.write_volatile(lists.len() as u32 + 1);
        run();
        for (i, old) in slots.into_iter().enumerate() {
            slot(manager, from + i).write_volatile(old);
        }
        for (&list, wait) in lists.iter().zip(waits) {
            (list as *mut usize).write_volatile(wait);
        }
        for (at, old) in [write, read, count].into_iter().zip(kept) {
            at.write_volatile(old);
        }
    }
}

/// How far apart the eyes stood in the frame before, as `f32` bits; 0: it was not drawn twice.
static LAST_SPAN: AtomicU32 = AtomicU32::new(0);

/// The right eye for the viewport of the frame about to run, if it is a left eye's of play.
///
/// # Safety
/// On the title's render thread with its image at `base`.
unsafe fn eye_of_frame(base: usize) -> Option<(usize, Viewport, Eye)> {
    let paused = PAUSES.iter().any(|&at| unsafe { ((base + at) as *const u8).read_volatile() } != 0);
    if paused || !READY.load(Ordering::Acquire) || !screen::twice_wanted() {
        return None;
    }
    let index = unsafe { ((base + VIEWPORT_DRAWN) as *const i32).read_volatile() };
    let at = base + VIEWPORTS + usize::try_from(index).ok().filter(|&i| i < 4)? * VIEWPORT_SIZE;
    let vp = unsafe { Viewport::read(at) };
    let camera: Matrix = vp.get(CAMERA);
    let old: Matrix = vp.get(OLD_CAMERA);
    let projection: Matrix = vp.get(REL_PROJECTION);
    let along = |m: &Matrix, metres: f32| [m[0][0] * metres, m[0][1] * metres, m[0][2] * metres];
    let unit = |m: &Matrix| (apart(along(m, 1.0), [0.0; 3]) - 1.0).abs() < 0.01;
    if !unit(&camera) || !perspective(&projection) {
        return None;
    }
    let span = crate::eye_distance(1.0 / projection[0][0]);
    let last = Some(f32::from_bits(LAST_SPAN.load(Ordering::Relaxed))).filter(|&s| s > 0.0).unwrap_or(span);
    let delta = along(&camera, span);
    let old_delta = if unit(&old) { along(&old, last) } else { delta };
    let eye = Eye { from: vp.place(), delta, old_delta, scale: [projection[0][0], projection[1][1]] };
    Some((at, vp, eye))
}

/// Waits for the present of the pass that just ran.
fn shown(before: u64, limit: Duration) -> bool {
    let until = Instant::now() + limit;
    while screen::presents() == before {
        if Instant::now() >= until {
            return false;
        }
        std::thread::sleep(Duration::from_micros(100));
    }
    true
}

/// For the log: pairs, failures in a row, lists, lists of the second pass, and milliseconds of the
/// first pass, the wait for it, the second pass and the wait for that.
struct Tally {
    pairs: u32,
    fails: u32,
    lists: [usize; 2],
    ms: [f64; 4],
}
static TALLY: Mutex<Tally> = Mutex::new(Tally { pairs: 0, fails: 0, lists: [0; 2], ms: [0.0; 4] });

fn send_constants_again(base: usize) {
    for i in 0..6 {
        // SAFETY: six words of the title's, on its render thread while no list is recorded.
        unsafe { word(base + CONSTANTS_SENT + i * 4).write_volatile(u32::MAX) };
    }
}

/// The title drew the world in this run.
pub static WORLD: AtomicBool = AtomicBool::new(false);

/// `once` runs the title's lists of a frame. When the frame can have two eyes, it runs twice.
fn run(manager: usize, once: impl Fn() -> u64) -> u64 {
    static TWICE_BEFORE: AtomicBool = AtomicBool::new(false);
    /// Pairs since the last single picture.
    static SINCE_SINGLE: AtomicU32 = AtomicU32::new(0);
    let base = BASE.load(Ordering::Acquire);
    // SAFETY: on the render thread; the image is mapped if `base` is set.
    let Some((at, left, eye)) = (base != 0 && manager != 0).then(|| unsafe { eye_of_frame(base) }).flatten() else {
        TWICE_BEFORE.store(false, Ordering::Relaxed);
        LAST_SPAN.store(0, Ordering::Relaxed);
        crate::interface::forget();
        return once();
    };
    WORLD.store(true, Ordering::Relaxed);
    let projection: Matrix = left.get(REL_PROJECTION);
    if crate::settings().fast {
        TWICE_BEFORE.store(false, Ordering::Relaxed);
        LAST_SPAN.store(0, Ordering::Relaxed);
        crate::interface::lens(projection[2][2], projection[3][2]);
        // (Those of a picture or two before: nobody waits for the card here.)
        let near = crate::interface::nearest();
        // SAFETY: as above.
        crate::converge(near, unsafe { moment::look(base, near) });
        fast_picture();
        return once();
    }
    if !TWICE_BEFORE.swap(true, Ordering::Relaxed) {
        // Presents of single frames can be on their way: each one that comes later is a pass's.
        let late = screen::settle();
        if late > 0 {
            log(&format!("twice: waited for {late} pictures of before"));
        }
        SINCE_SINGLE.store(0, Ordering::Relaxed);
        screen::wait_for_card(Duration::from_millis(500));
        light::forget();
    }
    let limit = Duration::from_millis(1500);
    let mut times = [0.0; 4];
    let mut clock = Instant::now();
    let mut lap = |i: usize, times: &mut [f64; 4]| {
        times[i] = clock.elapsed().as_secs_f64() * 1000.0;
        clock = Instant::now();
    };

    // SAFETY: the title's manager on its render thread.
    let start = unsafe { word(manager + READ).read_volatile() } as usize;
    let presents = screen::presents();
    scene::left_eye(Some(eye.delta));
    crate::interface::begins(projection[2][2], projection[3][2]);
    screen::set_pass(Some(0));
    send_constants_again(base);
    let ticks = light::ticks(base);
    if CUTS.load(Ordering::Relaxed) {
        // SAFETY: as above, before the lists run.
        unsafe { keep_whole(base, manager) };
    }
    light::pair(true);
    let result = once();
    lap(0, &mut times);
    // Both passes write the same upload memory of the title's, so the card has to be done with it.
    // ponytail: the card then stands while the second pass is recorded; keep two sets if it is slow.
    let first = shown(presents, limit) && screen::wait_for_card(limit);
    let near = if first { crate::interface::nearest() } else { None };
    lap(1, &mut times);

    // SAFETY: as above, the lists ran and none was given back.
    let (all, empty) = unsafe { (ran(manager, start), word(manager + COUNT).read_volatile() == 0) };
    // SAFETY: a list of the title's.
    let named = |list: usize| unsafe {
        (((list + LIST_KIND) as *const u32).read(), ((list + LIST_FUNCTION) as *const usize).read().wrapping_sub(base))
    };
    light::mirrors(all.iter().map(|&list| named(list)));
    let shared = |list: usize| {
        let (kind, function) = named(list);
        is_shared(kind, function)
    };
    let lists: Vec<usize> = all.iter().copied().filter(|&list| !shared(list)).collect();
    let mut second = false;
    if first && empty && !lists.is_empty() && lists.len() < RING - 2 {
        let mut right = left;
        right.move_to(&eye);
        // SAFETY: the title's viewport that only its drawing threads read, and none runs now.
        unsafe {
            right.rebuild();
            (at as *mut [u8; VIEWPORT_SIZE]).write_unaligned(right.0);
        }
        *EYE.write().unwrap_or_else(|e| e.into_inner()) = Some(eye);
        let presents = screen::presents();
        // SAFETY: on the render thread, and neither it nor the card works on a pass.
        let own_light = unsafe { light::right_eye(base) };
        light::probes_done(own_light.is_some());
        // SAFETY: as above.
        unsafe { light::move_planes(base, eye.delta) };
        // SAFETY: as above.
        unsafe { light::count_windows(base) };
        // SAFETY: as above.
        unsafe { light::count_rooms(base) };
        let viewport = (at - base - VIEWPORTS) / VIEWPORT_SIZE;
        let sun = unsafe { light::move_sun(base, viewport, eye.delta, less(eye.delta, eye.old_delta)) };
        // SAFETY: as above.
        let way = unsafe { light::move_way(base, less(eye.delta, eye.old_delta)) };
        // SAFETY: as above.
        let own_scene = unsafe { scene::right_eye(base, eye.from, eye.delta, encode(eye.place())) };
        screen::set_pass(Some(1));
        send_constants_again(base);
        // SAFETY: a number of the title's, on its render thread while no list is recorded.
        unsafe { word(base + STAINS_CLEARED).write_volatile(u32::MAX) };
        // SAFETY: as above.
        unsafe { light::place_lamps(eye.delta) };
        // SAFETY: as above.
        unsafe {
            again(manager, &lists, || {
                once();
                lap(2, &mut times);
                second = shown(presents, limit);
                lap(3, &mut times);
            });
            (at as *mut [u8; VIEWPORT_SIZE]).write_unaligned(left.0);
            // For the next left eye, and for single pictures.
            light::place_lamps([0.0; 3]);
        }
        light::probes_done(false);
        drop(own_scene);
        drop(own_light);
        drop(sun);
        drop(way);
        *EYE.write().unwrap_or_else(|e| e.into_inner()) = None;
    }
    light::pair(false);
    // (The way of the camera is back by now.)
    static WENT_ON: AtomicU32 = AtomicU32::new(0);
    if light::ticks(base) != ticks && WENT_ON.fetch_add(1, Ordering::Relaxed) % 100 == 0 {
        log(&format!("twice: the next tick changed the light's numbers while a pair was drawn, {} times so far", WENT_ON.load(Ordering::Relaxed)));
    }
    screen::set_pass(None);
    LAST_SPAN.store(left_span(&eye).to_bits(), Ordering::Relaxed);
    for list in std::mem::take(&mut *GIVEN_BACK.lock().unwrap_or_else(|e| e.into_inner())) {
        give_back_now(manager, list);
    }

    // While the game loads, a picture of before can come later than that. Then each present is counted as the next
    // pass's: the eyes are swapped and a tick apart until the next single picture. The last one is still to come here.
    if second && matches!(SINCE_SINGLE.fetch_add(1, Ordering::Relaxed), 0 | 7) {
        let late = screen::settle();
        if late > 0 {
            log(&format!("twice: {late} pictures came after a pair: the eyes were swapped, and are right from here on"));
        }
    }
    // After a pair that failed, its pictures can still come.
    if !second {
        TWICE_BEFORE.store(false, Ordering::Relaxed);
    }

    let mut tally = TALLY.lock().unwrap_or_else(|e| e.into_inner());
    if second {
        // SAFETY: on the render thread, and the image is mapped.
        crate::converge(near, unsafe { moment::look(base, near) });
        tally.fails = 0;
        tally.pairs += 1;
        tally.lists = [all.len(), lists.len()];
        (0..4).for_each(|i| tally.ms[i] += times[i]);
        if tally.pairs == 1 || tally.pairs % 150 == 0 {
            let n = f64::from(if tally.pairs == 1 { 1 } else { 150 });
            let [a, b, c, d] = tally.ms.map(|ms| ms / n);
            log(&format!(
                "twice: pair {}: {} lists, {} again; left {a:.1} ms and {b:.1} for the card, right {c:.1} and {d:.1}; moved: {} views, {} constants; its light swapped in {:.2} ms, its rays' scene built in {:.2}; scenes heard: {:?}, lamps with their own: {}; cameras for DLSS right, put right, other: {:?}",
                tally.pairs, tally.lists[0], tally.lists[1], MOVED[0].swap(0, Ordering::Relaxed), MOVED[1].swap(0, Ordering::Relaxed),
                f64::from(light::SPENT.swap(0, Ordering::Relaxed)) / 1000.0 / n,
                f64::from(scene::SPENT.swap(0, Ordering::Relaxed)) / 1000.0 / n,
                scene::HEARD.each_ref().map(|c| c.swap(0, Ordering::Relaxed)),
                // SAFETY: a number of the title's.
                unsafe { word(base + scene::LAMPS_APART).read_volatile() },
                crate::given::cameras()
            ));
            tally.ms = [0.0; 4];
        }
    } else {
        tally.fails += 1;
        log(&format!(
            "twice: no pair ({} in a row): left shown {first}, ring empty {empty}, {} lists, {} again",
            tally.fails,
            all.len(),
            lists.len()
        ));
        if tally.fails >= 5 {
            READY.store(false, Ordering::Release);
            log("twice: off, one picture from now on. Press Ctrl+F8 twice to try again");
        }
    }
    result
}

/// For the log: how long a picture takes in the fast way.
fn fast_picture() {
    static SINCE: Mutex<Option<(Instant, u32)>> = Mutex::new(None);
    let mut since = SINCE.lock().unwrap_or_else(|e| e.into_inner());
    let (from, pictures) = since.get_or_insert((Instant::now(), 0));
    // (After a while in the other way or in a menu it counts anew.)
    if from.elapsed() > Duration::from_secs(60) {
        *since = None;
    } else if *pictures == 600 {
        log(&format!("fast: 600 pictures, {:.1} ms each", from.elapsed().as_secs_f64() * 1000.0 / 600.0));
        *since = None;
    } else {
        *pictures += 1;
    }
}

fn left_span(eye: &Eye) -> f32 {
    apart(eye.delta, [0.0; 3])
}

extern "system" fn run_lists(manager: usize, b: usize, c: usize, d: usize) -> u64 {
    run(manager, || {
        // SAFETY: what the title calls there, with what it gave.
        let original: extern "system" fn(usize, usize, usize, usize) -> u64 = unsafe { std::mem::transmute(callee(&RUN)) };
        original(manager, b, c, d)
    })
}

/// After failures: from now on frames are drawn twice again.
pub fn try_again() {
    if BASE.load(Ordering::Acquire) != 0 {
        TALLY.lock().unwrap_or_else(|e| e.into_inner()).fails = 0;
        READY.store(true, Ordering::Release);
    }
}

/// The title's image, once it is mapped.
pub fn title() -> Option<usize> {
    let title = crate::modules().into_iter().find(|&(at, size)| {
        // SAFETY: inside a mapped image.
        size >= IMAGE_SIZE && unsafe { bytes::<7>(at + REBUILD_RVA) } == REBUILD_ENTRY
    })?;
    Some(title.0)
}

/// Whether the title runs: it made its device manager.
pub fn runs(base: usize) -> bool {
    // SAFETY: inside the title's image.
    unsafe { ((base + MANAGER) as *const usize).read_volatile() != 0 }
}

/// Places the hooks once the title runs. `None`: not yet.
pub fn install() -> Option<Result<(), String>> {
    let base = title().filter(|&base| runs(base))?;
    // SAFETY: the title's image, by its size and code.
    Some(unsafe { place_all(base) })
}

unsafe fn bytes<const N: usize>(at: usize) -> [u8; N] {
    unsafe { (at as *const [u8; N]).read_unaligned() }
}

/// How far into a thread's array of blocks the title's load of its block at `at` goes.
///
/// # Safety
/// `at` is that load, or the call that a runner put in its place.
unsafe fn block_place(at: usize) -> Option<usize> {
    const LOAD: [u8; 9] = [0x65, 0x48, 0x8B, 0x04, 0x25, 0x58, 0, 0, 0];
    let code: [u8; 9] = unsafe { bytes(at) };
    if code == LOAD {
        return Some(0); // the title is the program itself, whose block is the first
    }
    if code[0] != 0xE8 {
        return None;
    }
    // The runners' thunk: the load, then `lea rax, [rax + place]`.
    let thunk = (at + 5).wrapping_add_signed(i32::from_le_bytes([code[1], code[2], code[3], code[4]]) as isize);
    let code: [u8; 16] = unsafe { bytes(thunk) };
    (code[..9] == LOAD && code[9..12] == [0x48, 0x8D, 0x80]).then(|| u32::from_le_bytes([code[12], code[13], code[14], code[15]]) as usize)
}

unsafe fn place_all(base: usize) -> Result<(), String> {
    let functions: [(&str, usize, &[u8], usize, &AtomicUsize); 4] = [
        ("constants", UPLOAD_RVA, &UPLOAD_ENTRY, upload as *const () as usize, &UPLOAD),
        ("compute constants", COMPUTE_UPLOAD_RVA, &UPLOAD_ENTRY, compute_upload as *const () as usize, &COMPUTE_UPLOAD),
        ("set viewport", SET_VIEWPORT_RVA, &SET_VIEWPORT_ENTRY, set_viewport as *const () as usize, &SET_VIEWPORT),
        ("rays", RAYS_RVA, &RAYS_ENTRY, rays as *const () as usize, &RAYS),
    ];
    let [h0, h1, h2, h3, h4, h5, h6, h7] = HAIR;
    let calls = [
        (h0, hair::<0> as *const () as usize),
        (h1, hair::<1> as *const () as usize),
        (h2, hair::<2> as *const () as usize),
        (h3, hair::<3> as *const () as usize),
        (h4, hair::<4> as *const () as usize),
        (h5, hair::<5> as *const () as usize),
        (h6, hair::<6> as *const () as usize),
        (h7, hair::<7> as *const () as usize),
        (STRANDS[0], strands::<0> as *const () as usize),
        (STRANDS[1], strands::<1> as *const () as usize),
        (LET_GO, let_go as *const () as usize),
        (GIVE_BACK[0], give_back as *const () as usize),
        (GIVE_BACK[1], give_back as *const () as usize),
        (RUN, run_lists as *const () as usize),
    ];
    let mut patches = Vec::new();
    unsafe {
        let place = block_place(base + BLOCK_LOAD).ok_or("the title's thread block is not where it was")?;
        for (name, rva, entry, hook, original) in functions {
            if std::slice::from_raw_parts((base + rva) as *const u8, entry.len()) != entry {
                return Err(format!("{name}: other code at title+{rva:#x}"));
            }
            let (patch, was) = hook::function(base + rva, hook)?;
            original.store(was, Ordering::Release);
            patches.push(patch);
        }
        for (site, hook) in calls {
            if bytes::<5>(base + site.rva) != site.expected {
                return Err(format!("{}: other code at title+{:#x}", site.name, site.rva));
            }
            patches.push(hook::call(base + site.rva, hook)?);
        }
        BLOCK.store(place, Ordering::Release);
        BASE.store(base, Ordering::Release);
        if let Err(e) = hook::apply(&patches) {
            return Err(e);
        }
        if bytes::<7>(base + FREE_LIST) != FREE_LIST_ENTRY {
            CUTS.store(true, Ordering::Release);
            log("the program cuts the lighting into parts: it stays whole while both eyes are drawn");
        }
        log(&format!("title at {base:#x}, its thread block at {place:#x}, {} places", patches.len()));
        log(&format!("light and shadow for each eye: {:?} places", light::install(base)));
        if let Err(why) = crate::logo::install(base) {
            log(&format!("logo: does not wait for the opening film: {why}"));
        }
    }
    READY.store(true, Ordering::Release);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A camera turned about the vertical by `angle`, at `place`, and its view.
    fn camera(angle: f32, place: [f32; 3]) -> (Matrix, Matrix) {
        let (s, c) = angle.sin_cos();
        let axes = [[c, s, 0.0], [0.0, 0.0, 1.0], [s, -c, 0.0]];
        let mut camera = [[0.0; 4]; 4];
        let mut view = [[0.0; 4]; 4];
        for i in 0..3 {
            camera[i][..3].copy_from_slice(&axes[i]);
            for j in 0..3 {
                view[j][i] = axes[i][j];
            }
            view[3][i] = -(0..3).map(|j| place[j] * axes[i][j]).sum::<f32>();
        }
        camera[3] = [place[0], place[1], place[2], 1.0];
        view[3][3] = 1.0;
        (camera, view)
    }

    fn close(a: &Matrix, b: &Matrix) -> bool {
        a.iter().flatten().zip(b.iter().flatten()).all(|(a, b)| (a - b).abs() < 1e-3)
    }

    #[test]
    fn a_moved_viewport_is_the_right_eyes_own() {
        let (from, old_from) = ([31.95, -70.0, 12.0], [31.8, -70.1, 12.0]);
        let ((cam, view), (old_cam, old_view)) = (camera(0.4, from), camera(0.39, old_from));
        let along = |m: &Matrix| [m[0][0] * 0.2, m[0][1] * 0.2, 0.0];
        let eye = Eye { from, delta: along(&cam), old_delta: along(&old_cam), scale: [1.0, 1.7] };
        // Relative matrices: seen from the camera's own place.
        let old_rel = |place: [f32; 3], old: [f32; 3]| camera(0.39, less(old, place)).1;
        let mut vp = Viewport([0; VIEWPORT_SIZE]);
        let projection = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.7, 0.0, 0.0], [0.0, 0.0, 0.0, -1.0], [0.0, 0.0, 0.05, 0.0]];
        vp.edit(REL_PROJECTION, |m| *m = projection);
        vp.edit(VIEW, |m| *m = view);
        vp.edit(CAMERA, |m| *m = cam);
        vp.edit(OLD_VIEW, |m| *m = old_view);
        vp.edit(OLD_CAMERA, |m| *m = old_cam);
        vp.edit(REL_VIEW, |m| *m = camera(0.4, [0.0; 3]).1);
        vp.edit(REL_CAMERA, |m| *m = camera(0.4, [0.0; 3]).0);
        vp.edit(OLD_REL_VIEW, |m| *m = old_rel(from, old_from));
        vp.edit(CODE, |code| *code = encode(from));
        assert!(vp.is_main(&eye) && !eye.reached(vp.place()));

        vp.move_to(&eye);
        let (right, old_right) = (eye.place(), sum(old_from, eye.old_delta));
        assert!(close(&vp.get(VIEW), &camera(0.4, right).1) && close(&vp.get(CAMERA), &camera(0.4, right).0));
        assert!(close(&vp.get(OLD_VIEW), &camera(0.39, old_right).1));
        assert!(close(&vp.get(OLD_REL_VIEW), &old_rel(right, old_right)));
        // Over the edge of a square of 32 m.
        assert!(right[0] > 32.0 && apart(decode(vp.get(CODE)), right) < 1e-4);
        assert!(vp.is_main(&eye) && eye.reached(vp.place()));

        vp.keep_place(&eye);
        assert!(close(&vp.get(REL_VIEW), &camera(0.4, eye.delta).1) && close(&vp.get(REL_CAMERA), &camera(0.4, eye.delta).0));
        assert!(close(&vp.get(OLD_REL_VIEW), &old_rel(from, old_right)));

        // The constants alone: the same two ways, and never moved a second time.
        let block = Constants([camera(0.4, [0.0; 3]).1, projection, camera(0.4, [0.0; 3]).0, [[0.0; 4]; 4], old_rel(from, old_from), projection]);
        let (m, code) = constants_for(&eye, &block, encode(from), true).unwrap();
        assert!(close(&m.0[0], &camera(0.4, eye.delta).1) && close(&m.0[4], &old_rel(from, old_right)) && code == encode(from));
        assert!(constants_for(&eye, &m, code, true).is_none());
        let (m, code) = constants_for(&eye, &block, encode(from), false).unwrap();
        assert!(close(&m.0[0], &block.0[0]) && close(&m.0[4], &old_rel(right, old_right)));
        assert!(constants_for(&eye, &m, code, false).is_none());
        assert!(constants_for(&eye, &block, encode([90.0, 0.0, 0.0]), true).is_none());
    }

    /// The places against the player's own file, if `S3D_GAME` names it.
    #[test]
    fn the_places_are_the_games() {
        let Some(path) = std::env::var_os("S3D_GAME") else { return };
        let file = std::fs::read(path).unwrap();
        let at = |rva: usize| rva - 0x1000 + 0x400; // .text
        let mut calls = vec![RUN, LET_GO];
        calls.extend(HAIR.into_iter().chain(STRANDS).chain(GIVE_BACK));
        for site in calls {
            assert_eq!(file[at(site.rva)..][..5], site.expected, "{}", site.name);
        }
        let entries: [(usize, &[u8]); 8] = [
            (STAINS_ASKED.0, &STAINS_ASKED.1),
            (moment::PLAYER_AIMS, &moment::PLAYER_AIMS_ENTRY),
            (scene::CENTRE_WRITTEN.0, &scene::CENTRE_WRITTEN.1),
            (REBUILD_RVA, &REBUILD_ENTRY),
            (UPLOAD_RVA, &UPLOAD_ENTRY),
            (COMPUTE_UPLOAD_RVA, &UPLOAD_ENTRY),
            (SET_VIEWPORT_RVA, &SET_VIEWPORT_ENTRY),
            (RAYS_RVA, &RAYS_ENTRY),
        ];
        for (rva, entry) in entries {
            assert_eq!(&file[at(rva)..][..entry.len()], entry, "{rva:#x}");
        }
        let next = STAINS_ASKED.0 + 6;
        assert_eq!(next + u32::from_le_bytes(*STAINS_ASKED.1.last_chunk().unwrap()) as usize, STAINS_CLEARED);
        assert_eq!(callee(&GIVE_BACK[0]), 0x04EA_5B20);
        assert_eq!(callee(&GIVE_BACK[1]), 0x04EA_5B20);
        assert_eq!(callee(&RUN), 0x043C_38A0);
        // SAFETY: bytes of this test's.
        assert_eq!(unsafe { block_place(file[at(BLOCK_LOAD)..].as_ptr() as usize) }, Some(0));
    }

    #[test]
    fn the_ring_runs_the_lists_again_and_is_as_it_was() {
        // What the title's loop does: go to the next slot until one is empty.
        unsafe fn title(manager: usize) -> Vec<usize> {
            let mut lists = Vec::new();
            loop {
                unsafe {
                    let (read, count) = (word(manager + READ), word(manager + COUNT));
                    count.write(count.read() - 1);
                    read.write((read.read() + 1) % RING as u32);
                    match slot(manager, read.read() as usize).read() {
                        0 => return lists,
                        list => lists.push((list as *const usize).read() | list),
                    }
                }
            }
        }
        let mut memory = vec![0u64; 0x460 / 8 + 1];
        let manager = memory.as_mut_ptr() as usize;
        let mut made: Vec<Box<[usize; 4]>> = (0..5).map(|i| Box::new([i % 2, 0, 0, 0])).collect();
        let lists: Vec<usize> = made.iter_mut().map(|list| list.as_mut_ptr() as usize).collect();
        // SAFETY: memory of this test's.
        unsafe {
            word(manager + READ).write(125);
            word(manager + WRITE).write(3);
            word(manager + COUNT).write(6);
            for (i, &list) in lists.iter().enumerate() {
                slot(manager, 126 + i).write(list);
            }
            title(manager);
            assert_eq!(ran(manager, 125), lists);
            let before = memory.clone();
            let some = [lists[1], lists[3], lists[4]];
            let mut seen = Vec::new();
            again(manager, &some, || seen = title(manager));
            assert_eq!(seen, some); // with nothing left to wait for
            assert_eq!(before, memory);
        }
        assert!(made.iter().enumerate().all(|(i, list)| list[0] == i % 2));
    }

    #[test]
    fn a_runner_does_not_find_the_lists_that_it_cuts() {
        let base = 0x1_4000_0000;
        let functions = [base + CUT[0], base + 0x1000, base + CUT[1], base + CUT[0]];
        let mut memory = vec![0u64; 0x460 / 8 + 1];
        let manager = memory.as_mut_ptr() as usize;
        let mut made: Vec<Box<[usize; 4]>> = functions.iter().map(|&function| Box::new([0, function, 7, 0])).collect();
        // SAFETY: memory of this test's.
        unsafe {
            word(manager + READ).write(126);
            // The last one does not wait: it is no list of this frame.
            word(manager + COUNT).write(3);
            for (i, list) in made.iter_mut().enumerate() {
                slot(manager, 127 + i).write(list.as_mut_ptr() as usize);
            }
            keep_whole(base, manager);
        }
        let after: Vec<usize> = made.iter().map(|list| list[1]).collect();
        assert_eq!(after, [uncut::<0> as *const () as usize, functions[1], uncut::<1> as *const () as usize, functions[3]]);
        assert!(after[0] != after[2] && made.iter().all(|list| (list[0], list[2], list[3]) == (0, 7, 0)));
    }
}
