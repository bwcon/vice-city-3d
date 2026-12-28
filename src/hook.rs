//! Our code in place of a function or of one call. Every patch is made ready first. Then all other
//! threads stop for a moment while the few bytes change, so it does not matter when the add-on loads.

use std::collections::HashSet;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use iced_x86::{BlockEncoder, BlockEncoderOptions, Decoder, DecoderOptions, InstructionBlock};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Diagnostics::Debug::{CONTEXT, CONTEXT_FLAGS, FlushInstructionCache, GetThreadContext};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows::Win32::System::Memory::{
    MEM_COMMIT, MEM_FREE, MEM_RESERVE, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READWRITE, PAGE_PROTECTION_FLAGS, VirtualAlloc,
    VirtualProtect, VirtualQuery,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId, OpenThread, ResumeThread, SuspendThread, THREAD_GET_CONTEXT,
    THREAD_SUSPEND_RESUME,
};

/// Bytes to write at a place. `len` counts whole instructions, of which only the first bytes change.
pub struct Patch {
    at: usize,
    len: usize,
    bytes: [u8; 5],
}

const ROOM: usize = 0x1_0000;
/// Our memory near the code it serves, and how much of each is used.
static PAGES: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());

/// `size` bytes for code, within reach of a 32-bit jump from `target`.
fn near(target: usize, size: usize) -> Option<usize> {
    let mut pages = PAGES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(page) = pages.iter_mut().find(|p| p.0.abs_diff(target) < 0x6000_0000 && p.1 + size <= ROOM) {
        page.1 += size;
        return Some(page.0 + page.1 - size);
    }
    let steps = (0..0x4000usize).flat_map(|i| [target.checked_sub(i * ROOM), target.checked_add(i * ROOM)]).flatten();
    for at in steps.map(|at| at & !(ROOM - 1)).filter(|&at| at > ROOM) {
        let mut info = MEMORY_BASIC_INFORMATION::default();
        // SAFETY: asks about an address, then for free memory there.
        let made = unsafe {
            if VirtualQuery(Some(at as _), &mut info, size_of_val(&info)) == 0 || info.State != MEM_FREE {
                continue;
            }
            VirtualAlloc(Some(at as _), ROOM, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE) as usize
        };
        if made != 0 {
            pages.push((made, size));
            return Some(made);
        }
    }
    None
}

/// `jmp [rip+0]; <to>`
fn jump(to: usize) -> [u8; 14] {
    let mut code = [0xFF, 0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    code[6..].copy_from_slice(&to.to_le_bytes());
    code
}

/// `opcode rel32` at `at`, to a relay that goes on to `to`.
fn through_relay(opcode: u8, at: usize, to: usize) -> Result<[u8; 5], String> {
    let relay = near(at, 16).ok_or("no memory near the code")?;
    // SAFETY: 16 bytes of ours.
    unsafe { (relay as *mut [u8; 14]).write_unaligned(jump(to)) };
    let distance = i32::try_from(relay as i64 - (at as i64 + 5)).map_err(|_| "the relay is too far away")?;
    let mut bytes = [opcode, 0, 0, 0, 0];
    bytes[1..].copy_from_slice(&distance.to_le_bytes());
    Ok(bytes)
}

/// `hook` in place of the function at `at`. Also gives the address that runs the function as it was.
///
/// # Safety
/// A function starts at `at`, and no jump goes into its first five bytes.
pub unsafe fn function(at: usize, hook: usize) -> Result<(Patch, usize), String> {
    // SAFETY: a function's code, which is longer than this or followed by other code.
    let code = unsafe { std::slice::from_raw_parts(at as *const u8, 32) };
    let mut decoder = Decoder::with_ip(64, code, at as u64, DecoderOptions::NONE);
    let mut moved = Vec::new();
    while decoder.position() < 5 {
        let instruction = decoder.decode();
        if instruction.is_invalid() {
            return Err(format!("unknown code at {at:#x}"));
        }
        moved.push(instruction);
    }
    let len = decoder.position();
    let copy = near(at, 96).ok_or("no memory near the code")?;
    let encoded = BlockEncoder::encode(64, InstructionBlock::new(&moved, copy as u64), BlockEncoderOptions::NONE)
        .map_err(|e| format!("the code at {at:#x} does not move: {e}"))?
        .code_buffer;
    let whole: Vec<u8> = encoded.into_iter().chain(jump(at + len)).collect();
    if whole.len() > 96 {
        return Err(format!("the code at {at:#x} is too long"));
    }
    // SAFETY: 96 bytes of ours.
    unsafe { std::ptr::copy_nonoverlapping(whole.as_ptr(), copy as *mut u8, whole.len()) };
    Ok((Patch { at, len, bytes: through_relay(0xE9, at, hook)? }, copy))
}

/// Other bytes in place of the last five of one instruction.
pub fn bytes(at: usize, bytes: [u8; 5]) -> Patch {
    Patch { at, len: 5, bytes }
}

/// `hook` in place of what the call at `at` calls.
pub fn call(at: usize, hook: usize) -> Result<Patch, String> {
    either(0xE8, at, hook)
}

/// The same for a call (`0xE8`) or a jump (`0xE9`) to a function.
pub fn either(opcode: u8, at: usize, hook: usize) -> Result<Patch, String> {
    Ok(Patch { at, len: 5, bytes: through_relay(opcode, at, hook)? })
}

/// The call at `at`, to `callee`, is left out while `flag` is set. What it is given stays as it is.
///
/// # Safety
/// Nobody uses what `callee` gives back.
pub unsafe fn unless(at: usize, flag: &'static AtomicBool, callee: usize) -> Result<Patch, String> {
    // mov rax, flag; cmp byte [rax], 0; jne +14; jmp [rip+0]; <callee>; ret
    let mut code = [0u8; 30];
    code[..2].copy_from_slice(&[0x48, 0xB8]);
    code[2..10].copy_from_slice(&(flag.as_ptr() as usize).to_le_bytes());
    code[10..15].copy_from_slice(&[0x80, 0x38, 0, 0x75, 14]);
    code[15..29].copy_from_slice(&jump(callee));
    code[29] = 0xC3;
    let relay = near(at, 32).ok_or("no memory near the code")?;
    // SAFETY: 32 bytes of ours.
    unsafe { (relay as *mut [u8; 30]).write_unaligned(code) };
    let distance = i32::try_from(relay as i64 - (at as i64 + 5)).map_err(|_| "the relay is too far away")?;
    let mut bytes = [0xE8, 0, 0, 0, 0];
    bytes[1..].copy_from_slice(&distance.to_le_bytes());
    Ok(Patch { at, len: 5, bytes })
}

/// Every other thread of the process, stopped until this is dropped.
struct Stopped(Vec<HANDLE>);

impl Stopped {
    fn all() -> Result<Self, String> {
        let mut ids = Vec::new();
        // SAFETY: plain queries. Nothing between the first stop and the drop asks for memory: a stopped
        // thread can hold the lock of the heap.
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0).map_err(|e| e.to_string())?;
            let mut entry = THREADENTRY32 { dwSize: size_of::<THREADENTRY32>() as u32, ..Default::default() };
            let (ours, me) = (GetCurrentProcessId(), GetCurrentThreadId());
            let mut more = Thread32First(snapshot, &mut entry).is_ok();
            while more {
                if entry.th32OwnerProcessID == ours && entry.th32ThreadID != me {
                    ids.push(entry.th32ThreadID);
                }
                more = Thread32Next(snapshot, &mut entry).is_ok();
            }
            let _ = CloseHandle(snapshot);
            let threads: Vec<_> =
                ids.iter().filter_map(|&id| OpenThread(THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT, false, id).ok()).collect();
            for &thread in &threads {
                SuspendThread(thread);
            }
            Ok(Self(threads))
        }
    }

    /// Whether a stopped thread is about to run bytes that change.
    fn inside(&self, patches: &[Patch]) -> bool {
        #[repr(align(16))]
        struct Aligned(CONTEXT);
        self.0.iter().any(|&thread| {
            let mut context = Aligned(CONTEXT { ContextFlags: CONTEXT_FLAGS(0x10_0001), ..Default::default() });
            // SAFETY: a stopped thread. Asking also makes sure that it really stopped.
            unsafe { GetThreadContext(thread, &mut context.0) }.is_ok()
                && patches.iter().any(|p| (p.at + 1..p.at + p.len).contains(&(context.0.Rip as usize)))
        })
    }
}

impl Drop for Stopped {
    fn drop(&mut self) {
        for &thread in &self.0 {
            // SAFETY: handles of ours, each stopped once. (The list itself goes after this.)
            unsafe {
                ResumeThread(thread);
                let _ = CloseHandle(thread);
            }
        }
    }
}

/// Writes all `patches`, or none.
///
/// # Safety
/// They were made for the code that is mapped now.
pub unsafe fn apply(patches: &[Patch]) -> Result<(), String> {
    let places: HashSet<usize> = patches.iter().map(|p| p.at).collect();
    if places.len() != patches.len() {
        return Err("two patches for one place".into());
    }
    for _ in 0..200 {
        let stopped = Stopped::all()?;
        if !stopped.inside(patches) {
            let mut fails = 0;
            for patch in patches {
                let mut old = PAGE_PROTECTION_FLAGS(0);
                // SAFETY: mapped code that no thread runs now.
                unsafe {
                    if VirtualProtect(patch.at as _, 5, PAGE_EXECUTE_READWRITE, &mut old).is_err() {
                        fails += 1;
                        continue;
                    }
                    (patch.at as *mut [u8; 5]).write_unaligned(patch.bytes);
                    let _ = VirtualProtect(patch.at as _, 5, old, &mut old);
                    let _ = FlushInstructionCache(GetCurrentProcess(), Some(patch.at as _), 5);
                }
            }
            drop(stopped);
            return if fails == 0 { Ok(()) } else { Err(format!("{fails} places could not be written")) };
        }
        drop(stopped);
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    Err("the code never stood still".into())
}

/// Puts `hook` into slot `slot` of the function table of the object at `object`, and what was there into `original`.
///
/// # Safety
/// `object` is a COM object whose table has that slot.
pub unsafe fn slot(object: *mut std::ffi::c_void, slot: usize, hook: usize, original: &AtomicUsize) {
    // SAFETY: by the caller; one aligned word changes at once.
    unsafe {
        let at = (*(object as *const *mut usize)).add(slot);
        let was = at.read_volatile();
        if was != hook {
            original.store(was, Ordering::Release);
            let mut old = PAGE_PROTECTION_FLAGS(0);
            if VirtualProtect(at as _, 8, PAGE_EXECUTE_READWRITE, &mut old).is_ok() {
                at.write_volatile(hook);
                let _ = VirtualProtect(at as _, 8, old, &mut old);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static WAS: AtomicUsize = AtomicUsize::new(0);

    #[inline(never)]
    extern "system" fn double(n: usize) -> usize {
        std::hint::black_box(n) * 2 + std::hint::black_box(WAS.load(Ordering::Relaxed)).min(1) * 0
    }

    extern "system" fn hooked(n: usize) -> usize {
        // SAFETY: the function as it was.
        let was: extern "system" fn(usize) -> usize = unsafe { std::mem::transmute(WAS.load(Ordering::Relaxed)) };
        was(n) + 1
    }

    #[test]
    fn a_call_is_left_out_while_the_flag_is_set() {
        static FLAG: AtomicBool = AtomicBool::new(false);
        static SUM: AtomicUsize = AtomicUsize::new(0);
        extern "system" fn add(a: usize, b: usize, c: usize, d: usize, e: usize) {
            SUM.fetch_add(a + b + c + d + e, Ordering::Relaxed);
        }
        // SAFETY: a place in memory of ours that holds the call and nothing else runs.
        unsafe {
            let at = near(add as *const () as usize, 16).unwrap();
            let patch = unless(at, &FLAG, add as *const () as usize).unwrap();
            (at as *mut [u8; 5]).write_unaligned(patch.bytes);
            (at as *mut u8).write(0xE9); // as a jump, so that it can be called
            let call: extern "system" fn(usize, usize, usize, usize, usize) = std::mem::transmute(at);
            call(1, 2, 3, 4, 5);
            FLAG.store(true, Ordering::Relaxed);
            call(1, 2, 3, 4, 5);
            FLAG.store(false, Ordering::Relaxed);
            call(1, 2, 3, 4, 85);
        }
        assert_eq!(SUM.load(Ordering::Relaxed), 110);
    }

    #[test]
    fn a_function_is_replaced_while_threads_run_it() {
        let call: extern "system" fn(usize) -> usize = std::hint::black_box(double);
        let busy: Vec<_> = (0..4).map(|_| std::thread::spawn(move || (0..2_000_000).all(|n| call(n) / 2 == n))).collect();
        // SAFETY: our own function.
        unsafe {
            let (patch, was) = function(double as *const () as usize, hooked as *const () as usize).unwrap();
            WAS.store(was, Ordering::Relaxed);
            apply(&[patch]).unwrap();
        }
        assert_eq!(call(21), 43);
        assert!(busy.into_iter().all(|t| t.join().unwrap()));
    }
}
