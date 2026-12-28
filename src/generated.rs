//! DLSS frame generation makes frames of the two pictures before, and in 3D those are two eyes: the result is a
//! torn picture. The environment turns it off only in a runner that reads its settings after the mods.
//! So the call that turns it on is refused while 3D is on. Runners then show the game's own frames.

use std::ffi::{c_char, c_void};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::core::{s, w};

use crate::{hook, log, panel, screen, settings};

/// Streamline's number of the feature.
const DLSS_G: u32 = 1000;
/// `sl::Result::eErrorFeatureNotSupported`
const NOT_SUPPORTED: i32 = 32;
/// The mode, behind the options' common part. 0: off.
const MODE: usize = 32;

type FeatureFunction = unsafe extern "C" fn(u32, *const c_char, *mut *mut c_void) -> i32;
type SetOptions = unsafe extern "C" fn(*const c_void, *const u8) -> i32;
static SET_OPTIONS: AtomicUsize = AtomicUsize::new(0);

/// # Safety
/// `options` is null or Streamline's `DLSSGOptions`.
unsafe fn turns_on(options: *const u8) -> bool {
    !options.is_null() && unsafe { options.add(MODE).cast::<u32>().read_unaligned() } != 0
}

unsafe extern "C" fn set_options(viewport: *const c_void, options: *const u8) -> i32 {
    // SAFETY: what the runner calls with.
    unsafe {
        if settings().on && turns_on(options) {
            static SAID: AtomicBool = AtomicBool::new(false);
            if !SAID.swap(true, Ordering::Relaxed) {
                log("frame generation: refused, it mixes both eyes");
                panel::note("Frame generation is off\tIt does not work in 3D");
            }
            return NOT_SUPPORTED;
        }
        std::mem::transmute::<usize, SetOptions>(SET_OPTIONS.load(Ordering::Acquire))(viewport, options)
    }
}

/// Places the hook once Streamline has the feature. `None`: not yet.
pub fn install() -> Option<Result<(), String>> {
    // (With a picture on the screen the runner is done with starting Streamline.)
    if screen::presents() == 0 {
        return None;
    }
    // SAFETY: Streamline's own export, which gives no function when the feature is not there.
    unsafe {
        let library = GetModuleHandleW(w!("sl.interposer.dll")).ok()?;
        let function: FeatureFunction = std::mem::transmute(GetProcAddress(library, s!("slGetFeatureFunction"))?);
        let mut at = std::ptr::null_mut();
        if function(DLSS_G, s!("slDLSSGSetOptions").0.cast(), &mut at) != 0 || at.is_null() {
            return None;
        }
        Some(place(at as usize))
    }
}

/// # Safety
/// `at` is a function like [`SetOptions`] that stays loaded.
unsafe fn place(at: usize) -> Result<(), String> {
    unsafe {
        let (patch, was) = hook::function(at, set_options as *const () as usize)?;
        SET_OPTIONS.store(was, Ordering::Release);
        hook::apply(&[patch])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[inline(never)]
    unsafe extern "C" fn streamline(viewport: *const c_void, options: *const u8) -> i32 {
        std::hint::black_box(viewport as usize as i32 + unsafe { options.add(MODE).read() } as i32)
    }

    #[test]
    fn frame_generation_stays_off_while_3d_is_on() {
        let options = |mode: u8| {
            let mut o = [0u8; 64];
            o[MODE] = mode;
            o
        };
        let call = |mode: u8| unsafe { std::hint::black_box(streamline as SetOptions)(100 as *const c_void, options(mode).as_ptr()) };
        assert_eq!((call(0), call(1)), (100, 101));
        // SAFETY: this test's own function.
        unsafe { place(streamline as *const () as usize) }.unwrap();
        assert!(settings().on, "the default");
        assert_eq!((call(0), call(1)), (100, NOT_SUPPORTED));
    }
}
