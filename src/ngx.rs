//! DLSS builds each picture on the ones before. With one history for two eyes each eye gets the
//! other's picture mixed in, so each DLSS feature gets a twin that only the right eye uses. The same is true of
//! neural rendering, which works on the finished picture and also builds on the ones before.
//!
//! The idea is that of VI-vr-port (`crates/vi-vr-proxy/src/ngx_hooks.rs`, GPL-3.0-or-later).

use std::ffi::{c_char, c_void};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::Graphics::Direct3D12::{ID3D12Device, ID3D12GraphicsCommandList, ID3D12Resource};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, DXGI_QUERY_VIDEO_MEMORY_INFO, IDXGIAdapter3, IDXGIFactory4};
use windows::core::{Interface, s, w};

use crate::{given, hook, interface, log, screen, twice};

type Create = unsafe extern "C" fn(*mut c_void, u32, *mut c_void, *mut *mut c_void) -> u32;
type Evaluate = unsafe extern "C" fn(*mut c_void, *const c_void, *mut c_void, *mut c_void) -> u32;
type Release = unsafe extern "C" fn(*mut c_void) -> u32;
type GetResource = unsafe extern "C" fn(*const c_void, *const c_char, *mut *mut c_void) -> u32;
type GetNumber = unsafe extern "C" fn(*const c_void, *const c_char, *mut u32) -> u32;
type SetNumber = unsafe extern "C" fn(*mut c_void, *const c_char, i32);

static CREATE: AtomicUsize = AtomicUsize::new(0);
static EVALUATE: AtomicUsize = AtomicUsize::new(0);
static RELEASE: AtomicUsize = AtomicUsize::new(0);

struct Twin {
    left: usize,
    right: usize,
    /// The number of pairs shown when it was used last.
    used: u64,
}
/// No pair has this number or the one after it.
const NEVER: u64 = u64::MAX / 2;
static TWINS: Mutex<Vec<Twin>> = Mutex::new(Vec::new());

/// The place of `Set(name, int)` in the table of a parameter map, as both runners use it.
const SET_I32: usize = 3;
/// The same of `Get(name, pointer)`, `Get(name, D3D12 resource)` and `Get(name, unsigned int)`.
const GET_POINTER: usize = 8;
const GET_RESOURCE: usize = 9;
const GET_U32: usize = 12;
const SET_U32: usize = 4;
const NEURAL: u32 = 18;
/// Super resolution, ray reconstruction and neural rendering. (Frame generation has no use for a twin.)
const TWINNED: [u32; 3] = [1, 13, NEURAL];

fn well(said: u32) -> bool {
    said & 0xFFF0_0000 != 0xBAD0_0000
}

/// Places the hooks once the driver's part is loaded. `None`: not yet.
pub fn install() -> Option<Result<(), String>> {
    // SAFETY: plain queries by name.
    let module = unsafe { GetModuleHandleW(w!("_nvngx.dll")) }.ok()?;
    let place = |name| unsafe { GetProcAddress(module, name) }.map(|f| f as usize).ok_or("an export is missing");
    Some((|| {
        let places = [
            (place(s!("NVSDK_NGX_D3D12_CreateFeature"))?, create as *const () as usize, &CREATE),
            (place(s!("NVSDK_NGX_D3D12_EvaluateFeature"))?, evaluate as *const () as usize, &EVALUATE),
            (place(s!("NVSDK_NGX_D3D12_ReleaseFeature"))?, release as *const () as usize, &RELEASE),
        ];
        let mut patches = Vec::new();
        for (at, hook, original) in places {
            // SAFETY: exported functions of a library that stays loaded.
            let (patch, was) = unsafe { hook::function(at, hook)? };
            original.store(was, Ordering::Release);
            patches.push(patch);
        }
        // SAFETY: made just now for this code.
        unsafe { hook::apply(&patches) }
    })())
}

// Tequila calls neural rendering past the driver's part, through a small library that takes the function to
// call before its arguments. The library sees who calls it, so our calls go the same way.
type NeuralCreate = unsafe extern "C" fn(usize, *mut c_void, u32, *mut c_void, *mut *mut c_void) -> u32;
type NeuralEvaluate = unsafe extern "C" fn(usize, *mut c_void, *const c_void, *mut c_void, *const c_void) -> u32;
type NeuralRelease = unsafe extern "C" fn(usize, *mut c_void) -> u32;
/// Tequila's function to create, and the library's that it calls.
static NEURAL_CREATE: [AtomicUsize; 2] = [const { AtomicUsize::new(0) }; 2];
static NEURAL_EVALUATE: AtomicUsize = AtomicUsize::new(0);
static NEURAL_RELEASE: AtomicUsize = AtomicUsize::new(0);

/// The same for neural rendering as Tequila calls it. `None`: it is not loaded (yet).
pub fn install_neural() -> Option<Result<(), String>> {
    // SAFETY: plain queries by name.
    let [ours, library] = [w!("tequila_nvngx.dll"), w!("nvngx_dlssnr.dll")].map(|name| unsafe { GetModuleHandleW(name) }.ok());
    let (ours, library) = (ours?, library?);
    let place = |module, name| unsafe { GetProcAddress(module, name) }.map(|f| f as usize).ok_or("an export is missing");
    Some((|| {
        NEURAL_CREATE[0].store(place(ours, s!("tequila_nr_create"))?, Ordering::Release);
        NEURAL_CREATE[1].store(place(library, s!("NVSDK_NGX_D3D12_CreateFeature"))?, Ordering::Release);
        // SAFETY: exported functions of a library that stays loaded.
        unsafe {
            let (evaluates, evaluate) = hook::function(place(ours, s!("tequila_nr_evaluate"))?, neural_evaluate as *const () as usize)?;
            let (releases, release) = hook::function(place(ours, s!("tequila_nr_release"))?, neural_release as *const () as usize)?;
            NEURAL_EVALUATE.store(evaluate, Ordering::Release);
            NEURAL_RELEASE.store(release, Ordering::Release);
            hook::apply(&[evaluates, releases])
        }
    })())
}

/// The card's memory in use, in MiB.
fn memory(list: *mut c_void) -> Option<u64> {
    // SAFETY: the renderer's open list, and plain queries.
    unsafe {
        let mut device: Option<ID3D12Device> = None;
        ID3D12GraphicsCommandList::from_raw_borrowed(&list)?.GetDevice(&mut device).ok()?;
        let card: IDXGIAdapter3 = CreateDXGIFactory1::<IDXGIFactory4>().ok()?.EnumAdapterByLuid(device?.GetAdapterLuid()).ok()?;
        let mut used = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        card.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut used).ok()?;
        Some(used.CurrentUsage >> 20)
    }
}

unsafe extern "C" fn neural_evaluate(f: usize, list: *mut c_void, handle: *const c_void, parameters: *mut c_void, progress: *const c_void) -> u32 {
    let mut used = handle;
    // SAFETY: what the renderer calls with. It lets in one call at a time.
    unsafe {
        if screen::pass() == Some(1) && crate::settings().twin {
            if right_eyes(handle, parameters).is_none() {
                // The map still says what the left eye's was made for.
                let create: NeuralCreate = std::mem::transmute(NEURAL_CREATE[0].load(Ordering::Acquire));
                let (before, mut right) = (memory(list), std::ptr::null_mut());
                let said = create(NEURAL_CREATE[1].load(Ordering::Acquire), list, NEURAL, parameters, &mut right);
                log(&format!("neural rendering: its twin for the right eye: {said:#x}; the card's memory in use, in MiB: {before:?}, then {:?}", memory(list)));
                // (Without a twin both eyes go on with one.)
                let right = if well(said) && !right.is_null() { right as usize } else { handle as usize };
                TWINS.lock().unwrap_or_else(|e| e.into_inner()).push(Twin { left: handle as usize, right, used: NEVER });
            }
            used = right_eyes(handle, parameters).unwrap_or(handle);
        }
        std::mem::transmute::<usize, NeuralEvaluate>(NEURAL_EVALUATE.load(Ordering::Acquire))(f, list, used, parameters, progress)
    }
}

unsafe extern "C" fn neural_release(f: usize, handle: *mut c_void) -> u32 {
    // SAFETY: as in `release`.
    unsafe {
        let original: NeuralRelease = std::mem::transmute(NEURAL_RELEASE.load(Ordering::Acquire));
        if let Some(right) = gone(handle) {
            original(f, right);
        }
        original(f, handle)
    }
}

/// The twin of `handle`, for a use in the right eye's pass. If it was not used for the pair before, it is told in
/// `parameters` to forget the past.
///
/// # Safety
/// `parameters` is a live map of the library's.
unsafe fn right_eyes(handle: *const c_void, parameters: *mut c_void) -> Option<*const c_void> {
    let pairs = screen::pairs();
    let mut twins = TWINS.lock().unwrap_or_else(|e| e.into_inner());
    let twin = twins.iter_mut().find(|t| t.left == handle as usize)?;
    // (More than one use in a pass is possible.)
    let follows = twin.used == pairs || twin.used == pairs.wrapping_sub(1);
    if !follows {
        // SAFETY: by the caller: its table's functions for whole numbers. Each feature reads one of the two.
        unsafe {
            let table = *(parameters as *const *const usize);
            let set: SetNumber = std::mem::transmute(table.add(SET_I32).read());
            set(parameters, c"Reset".as_ptr(), 1);
            let set: unsafe extern "C" fn(*mut c_void, *const c_char, u32) = std::mem::transmute(table.add(SET_U32).read());
            set(parameters, c"DLSSNR.Reset".as_ptr(), 1);
        }
    }
    twin.used = pairs;
    Some(twin.right as _)
}

/// The renderer lets go of `handle`: its twin, if it has one of its own.
fn gone(handle: *mut c_void) -> Option<*mut c_void> {
    let mut twins = TWINS.lock().unwrap_or_else(|e| e.into_inner());
    let at = twins.iter().position(|t| t.left == handle as usize)?;
    Some(twins.swap_remove(at).right as *mut c_void).filter(|&right| right != handle)
}

unsafe extern "C" fn create(list: *mut c_void, feature: u32, parameters: *mut c_void, handle: *mut *mut c_void) -> u32 {
    // SAFETY: the function as it was, with what it was called with, and a second time for the twin.
    unsafe {
        let original: Create = std::mem::transmute(CREATE.load(Ordering::Acquire));
        let said = original(list, feature, parameters, handle);
        if well(said) && TWINNED.contains(&feature) && !handle.is_null() && crate::settings().twin {
            let mut right = std::ptr::null_mut();
            let twin = original(list, feature, parameters, &mut right);
            log(&format!("DLSS feature {feature} made, its twin for the right eye: {twin:#x}"));
            if well(twin) && !right.is_null() {
                let mut twins = TWINS.lock().unwrap_or_else(|e| e.into_inner());
                twins.push(Twin { left: *handle as usize, right: right as usize, used: NEVER });
            }
        }
        said
    }
}

/// How much of its pictures DLSS is told to use.
unsafe fn used_size(parameters: *const c_void) -> [u32; 2] {
    // SAFETY: by the caller, a live map of the library's.
    unsafe {
        let number: GetNumber = std::mem::transmute((*(parameters as *const *const usize)).add(GET_U32).read());
        [c"DLSS.Render.Subrect.Dimensions.Width", c"DLSS.Render.Subrect.Dimensions.Height"].map(|name| {
            let mut n = 0;
            if well(number(parameters, name.as_ptr(), &mut n)) { n } else { 0 }
        })
    }
}

/// Puts the camera in `parameters` right.
///
/// # Safety
/// As [`measure`], in pass `pass` of a pair.
unsafe fn look(parameters: *const c_void, pass: usize) {
    // SAFETY: by the caller. (The view is the renderer's own, made for this call.)
    unsafe {
        let table = *(parameters as *const *const usize);
        let get: GetResource = std::mem::transmute(table.add(GET_POINTER).read());
        let mut view = std::ptr::null_mut();
        if well(get(parameters, c"WorldToViewMatrix".as_ptr(), &mut view))
            && let Some(view) = (view as *mut given::Matrix).as_mut()
            && let Some(now) = twice::view_now()
        {
            given::camera(view, &now, pass);
        }
    }
}

/// Tells `interface` of the depth in `parameters`.
///
/// # Safety
/// The list and the map of a call to evaluate, which come from the renderer.
unsafe fn measure(list: *mut c_void, parameters: *const c_void, fast: bool) -> Result<(), String> {
    // SAFETY: by the caller. The depth is there to be read by the library's programs on this list, and
    // the library binds programs and heaps of its own, so the renderer counts on none of them after it.
    unsafe {
        let table = *(parameters as *const *const usize);
        let get: GetResource = std::mem::transmute(table.add(GET_RESOURCE).read());
        let mut depth = std::ptr::null_mut();
        if !well(get(parameters, c"Depth".as_ptr(), &mut depth)) || depth.is_null() {
            return Err("DLSS gets no depth".into());
        }
        let size = used_size(parameters);
        let list = ID3D12GraphicsCommandList::from_raw_borrowed(&list).ok_or("no list")?;
        let depth = ID3D12Resource::from_raw_borrowed(&depth).ok_or("no depth")?;
        interface::sees(list, depth, size, fast)
    }
}

unsafe extern "C" fn evaluate(list: *mut c_void, handle: *const c_void, parameters: *mut c_void, callback: *mut c_void) -> u32 {
    let mut used = handle;
    let now = crate::settings();
    let fast = now.fast && screen::pass().is_none() && screen::twice_wanted() && interface::has_lens();
    if (fast || screen::pass() == Some(0) && (now.hud || now.near))
        // SAFETY: what the renderer calls with.
        && let Err(why) = unsafe { measure(list, parameters, fast) }
    {
        interface::said_once(&why);
    }
    if let Some(pass) = screen::pass() {
        // SAFETY: what the renderer calls with.
        unsafe { look(parameters, pass as usize) };
    }
    if screen::pass() == Some(1) {
        // SAFETY: what the renderer calls with.
        used = unsafe { right_eyes(handle, parameters) }.unwrap_or(handle);
    }
    // SAFETY: as in `create`; the twin was made with the same parameters.
    unsafe { std::mem::transmute::<usize, Evaluate>(EVALUATE.load(Ordering::Acquire))(list, used, parameters, callback) }
}

unsafe extern "C" fn release(handle: *mut c_void) -> u32 {
    // SAFETY: as in `create`. Who lets go of a feature knows that the card is done with it.
    unsafe {
        let original: Release = std::mem::transmute(RELEASE.load(Ordering::Acquire));
        if let Some(right) = gone(handle) {
            original(right);
        }
        original(handle)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::LibraryLoader::{LOAD_WITH_ALTERED_SEARCH_PATH, LoadLibraryExW};
    use windows::core::HSTRING;

    static LAST: AtomicUsize = AtomicUsize::new(0);
    static RESETS: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn makes(_: *mut c_void, feature: u32, _: *mut c_void, handle: *mut *mut c_void) -> u32 {
        assert_eq!(feature, NEURAL);
        // SAFETY: the place of `neural_evaluate`.
        unsafe { *handle = 0x222 as _ };
        1
    }
    unsafe extern "C" fn works(_: *mut c_void, handle: *const c_void, _: *mut c_void, _: *const c_void) -> u32 {
        LAST.store(handle as usize, Ordering::Relaxed);
        1
    }
    unsafe extern "C" fn goes(_: *mut c_void) -> u32 {
        RESETS.fetch_add(1000, Ordering::Relaxed);
        1
    }
    unsafe extern "C" fn sets(_: *mut c_void, name: *const c_char, _: u32) {
        // SAFETY: a name with an end.
        RESETS.fetch_add(usize::from(unsafe { std::ffi::CStr::from_ptr(name) } == c"DLSSNR.Reset"), Ordering::Relaxed);
    }

    /// Tequila's own small library, if `S3D_FORWARDER` names it, with a stand-in for the model.
    #[test]
    fn neural_rendering_has_a_memory_for_each_eye() {
        let Some(path) = std::env::var_os("S3D_FORWARDER") else { return };
        // SAFETY: the functions by their declarations, and a map that is only a table.
        unsafe {
            let module = LoadLibraryExW(&HSTRING::from(path.as_os_str()), None, LOAD_WITH_ALTERED_SEARCH_PATH).unwrap();
            let place = |name| GetProcAddress(module, name).unwrap() as usize;
            let evaluate: NeuralEvaluate = std::mem::transmute(place(s!("tequila_nr_evaluate")));
            let release: NeuralRelease = std::mem::transmute(place(s!("tequila_nr_release")));
            NEURAL_CREATE[0].store(place(s!("tequila_nr_create")), Ordering::Release);
            NEURAL_CREATE[1].store(makes as *const () as usize, Ordering::Release);
            let (one, was) = hook::function(evaluate as *const () as usize, neural_evaluate as *const () as usize).unwrap();
            NEURAL_EVALUATE.store(was, Ordering::Release);
            let (two, was) = hook::function(release as *const () as usize, neural_release as *const () as usize).unwrap();
            NEURAL_RELEASE.store(was, Ordering::Release);
            hook::apply(&[one, two]).unwrap();
            let table = [sets as *const () as usize; 17];
            let mut map = table.as_ptr();
            let mut used = |pass| {
                screen::set_pass(pass);
                assert_eq!(evaluate(works as *const () as usize, std::ptr::null_mut(), 0x111 as _, (&raw mut map).cast(), std::ptr::null()), 1);
                screen::set_pass(None);
                LAST.load(Ordering::Relaxed)
            };
            assert_eq!([used(None), used(Some(0)), used(Some(1)), used(Some(0)), used(Some(1))], [0x111, 0x111, 0x222, 0x111, 0x222]);
            assert_eq!(RESETS.load(Ordering::Relaxed), 1, "only the first use forgets");
            release(goes as *const () as usize, 0x111 as _);
            assert_eq!(RESETS.load(Ordering::Relaxed), 2001, "both go");
        }
    }

    /// The hooks on the driver's own file, if `S3D_NGX` names it.
    #[test]
    fn the_drivers_part_takes_the_hooks() {
        let Some(path) = std::env::var_os("S3D_NGX") else { return };
        // SAFETY: the driver's library. It was not begun, so a feature that is not there is an error.
        unsafe {
            let module = LoadLibraryExW(&HSTRING::from(path.as_os_str()), None, LOAD_WITH_ALTERED_SEARCH_PATH).unwrap();
            let called: Release = std::mem::transmute(GetProcAddress(module, s!("NVSDK_NGX_D3D12_ReleaseFeature")).unwrap());
            let before = called(std::ptr::null_mut());
            install().unwrap().unwrap();
            assert_ne!(RELEASE.load(Ordering::Relaxed), called as usize);
            assert_eq!(called(std::ptr::null_mut()), before);
            println!("{before:#x}");
        }
    }
}
