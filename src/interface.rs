//! The game's interface (map, texts, crosshair, markers), each part at a depth of its own.
//!
//! Tequila's native version lays the interface over the picture only as it presents. Drawn into both
//! eyes' pictures it would lie where the horizon is. So its present is told that there is none, and
//! `screen` lays the interface over both eyes itself: what is large, or at the picture's edges, in the
//! screen, and small separate things at the distance of the nearest thing they cover. The nearest,
//! because nothing that a marker lies on can stand in front of it.
//!
//! Vodka Continued and Larp More Better copy the finished picture into the back buffer and draw the
//! interface over it. There this draw goes into a picture of ours instead ([`layer`]).
//!
//! The left eye is the title's own camera, so markers fit its picture. The distances come from the
//! depth that DLSS gets for it. Both pictures are looked at in [`CELLS`]. Where the interface covers a
//! fifth of the picture, or falls into very many things, it is a menu, and all of it stays in the
//! screen. A thing follows a new distance over a moment.
//!
//! The finding of things is from our own build of Vodka VR (`crates/larp-gpu/src/vr/pins.rs`).

use std::cell::Cell;
use std::ffi::c_void;
use std::mem::{ManuallyDrop, offset_of};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::Instant;

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::{HRESULT, Interface, Result, s};

use crate::{hook, log, panes, scene, screen, settings};

/// Cells across and down. The programs here and in `screen` have the same numbers.
pub const CELLS: [u32; 2] = [120, 68];
pub const COUNT: u64 = (CELLS[0] * CELLS[1]) as u64;

// --- The interface apart from the picture ----------------------------------------------------------

type View = unsafe extern "system" fn(*mut c_void, *mut c_void, *const D3D12_SHADER_RESOURCE_VIEW_DESC, D3D12_CPU_DESCRIPTOR_HANDLE);
type Numbers = unsafe extern "system" fn(*mut c_void, u32, u32, *const c_void, u32);
static VIEW: AtomicUsize = AtomicUsize::new(0);
static NUMBERS: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    /// The texture this thread made its last view of, and the view's format.
    static LAST: Cell<(usize, i32)> = const { Cell::new((0, 0)) };
}
/// The interface that a present left out.
static LEFT_OUT: Mutex<Option<(ID3D12Resource, DXGI_FORMAT)>> = Mutex::new(None);
/// Where the last present laid the picture (left, top, width, height), and the size of the window it did that in.
static LAID: Mutex<([u32; 4], (u32, u32))> = Mutex::new(([0; 4], (0, 0)));

/// The picture in the middle of a window of another shape, with black beside it: SUSPECT makes its window as
/// large as the screen, and glasses in their 3D mode are two pictures wide. `None`: it fills the window, or
/// nobody said where it lies.
// (`window::shrink` then makes the window as large as the picture.)
pub fn middle(window: (u32, u32)) -> Option<[u32; 4]> {
    let mut last = LAID.lock().unwrap_or_else(|e| e.into_inner());
    last.1 = window;
    in_middle(last.0, window)
}

/// The size of the pictures in the last present. Nothing: nobody said.
pub fn picture() -> (u32, u32) {
    let [_, _, w, h] = LAID.lock().unwrap_or_else(|e| e.into_inner()).0;
    (w, h)
}

fn in_middle(laid: [u32; 4], window: (u32, u32)) -> Option<[u32; 4]> {
    let [x, y, w, h] = laid;
    let even = |at: u32, n: u32, all: u32| n > 0 && at.checked_add(n).and_then(|end| all.checked_sub(end)).is_some_and(|rest| rest.abs_diff(at) <= 1);
    ((x, y) != (0, 0) && even(x, w, window.0) && even(y, h, window.1)).then_some(laid)
}

/// Hears from now on how the presents of `queue`'s device are drawn.
pub fn install(queue: &ID3D12CommandQueue) -> Result<()> {
    // SAFETY: plain creations; the tables stay with the library.
    unsafe {
        let mut device: Option<ID3D12Device> = None;
        queue.GetDevice(&mut device)?;
        let device = device.unwrap();
        hook::slot(device.as_raw(), offset_of!(ID3D12Device_Vtbl, CreateShaderResourceView) / 8, view as *const () as usize, &VIEW);
        for kind in [D3D12_COMMAND_LIST_TYPE_DIRECT, D3D12_COMMAND_LIST_TYPE_COMPUTE] {
            let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(kind)?;
            let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, kind, &allocator, None)?;
            let table = |list: &ID3D12GraphicsCommandList| *(list.as_raw() as *const *const usize);
            let open = table(&list);
            list.Close()?;
            if table(&list) == open {
                for (at, ours, was) in slots(kind) {
                    hook::slot(list.as_raw(), at, ours, was);
                }
                continue;
            }
            // Newer versions (Tequila brings 1.620) give each open list a table of its own, which the
            // driver fills. All closed ones of a kind share a table, and that is where each list is opened.
            let there = table(&list).add(RESET_SLOT).read_volatile();
            let known = RESET.load(Ordering::Acquire);
            if known == 0 || known == there {
                hook::slot(list.as_raw(), RESET_SLOT, reset as *const () as usize, &RESET);
            } else if there != reset as *const () as usize {
                said_once("a kind of list is opened in another way");
            }
        }
    }
    Ok(())
}

const RESET_SLOT: usize = offset_of!(ID3D12GraphicsCommandList_Vtbl, Reset) / 8;
const COPY_ALL: usize = offset_of!(ID3D12GraphicsCommandList_Vtbl, CopyResource) / 8;
const SET_NUMBERS: usize = offset_of!(ID3D12GraphicsCommandList_Vtbl, SetGraphicsRoot32BitConstants) / 8;

/// The slots of a list's table that are ours: each with what goes there and the place for what was there.
/// The scene's is here for the lists that were made before us: Larp More Better goes on with many of them.
/// Only a direct list draws, and in other ones the functions for that can be other ones.
fn slots(kind: D3D12_COMMAND_LIST_TYPE) -> impl Iterator<Item = (usize, usize, &'static AtomicUsize)> {
    let draws = [(SET_NUMBERS, numbers as *const () as usize, &NUMBERS), (COPY_ALL, copy as *const () as usize, &COPY), panes::slot()].into_iter();
    std::iter::once(scene::slot()).chain(draws.filter(move |_| kind == D3D12_COMMAND_LIST_TYPE_DIRECT))
}

type Reset = unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void) -> HRESULT;
static RESET: AtomicUsize = AtomicUsize::new(0);

unsafe extern "system" fn reset(this: *mut c_void, allocator: *mut c_void, state: *mut c_void) -> HRESULT {
    // SAFETY: what was there before us, with what it was called with. The list is this thread's then, and
    // its table is memory of its own.
    unsafe {
        let closed = *(this as *const usize);
        let result = std::mem::transmute::<usize, Reset>(RESET.load(Ordering::Acquire))(this, allocator, state);
        let table = *(this as *const *mut usize);
        if result.is_ok() && table as usize != closed {
            let kind = ID3D12GraphicsCommandList::from_raw_borrowed(&this).map_or(D3D12_COMMAND_LIST_TYPE_NONE, |l| l.GetType());
            for (at, ours, was) in slots(kind) {
                let at = table.add(at);
                let there = at.read_volatile();
                if there != ours {
                    match was.compare_exchange(0, there, Ordering::AcqRel, Ordering::Acquire) {
                        Err(known) if known != there => said_once("a kind of list sets its numbers in another way"),
                        _ => at.write_volatile(ours),
                    }
                }
            }
        }
        result
    }
}

unsafe extern "system" fn view(this: *mut c_void, of: *mut c_void, desc: *const D3D12_SHADER_RESOURCE_VIEW_DESC, to: D3D12_CPU_DESCRIPTOR_HANDLE) {
    // SAFETY: what was there before us, with what it was called with.
    unsafe {
        LAST.set((of as usize, desc.as_ref().map_or(0, |d| d.Format.0)));
        std::mem::transmute::<usize, View>(VIEW.load(Ordering::Acquire))(this, of, desc, to);
    }
}

/// Numbers of the native version's present (`shaders/screen.hlsl` there): places of the two views, what
/// to do, white, size, light, how the interface lies (3), where the picture begins (2), and four more.
/// 0.7.2 has three more behind them (the tint of the picture alone): what is new stays as it is given.
pub const PRESENT_NUMBERS: usize = 17;
const MOST_NUMBERS: usize = 32;

/// The numbers without the interface, if they are a present's that lays it over the picture as it is.
// ponytail: with HDR, a radar moved by the runner or other black bars, it stays in the picture, as far as the
// horizon. Do here what `screen.hlsl` does if somebody plays so.
/// (`screen` takes a picture `in_the_middle` without the black.)
fn without(given: &[u32; PRESENT_NUMBERS], in_the_middle: bool) -> Option<[u32; PRESENT_NUMBERS]> {
    const LAID_OVER: u32 = 1;
    let plain = given[1] == given[0].wrapping_add(1)
        && given[2] == LAID_OVER
        && given[3] == 0
        && given[7] == 1f32.to_bits()
        && given[8] == 0
        && (given[10..12] == [0, 0] || in_the_middle)
        && given[12] == 1f32.to_bits();
    let mut less = *given;
    less[2] = 0;
    plain.then_some(less)
}

unsafe extern "system" fn numbers(this: *mut c_void, parameter: u32, count: u32, from: *const c_void, offset: u32) {
    // SAFETY: as in `view`; the caller gives `count` numbers; the texture lives, its view was made just now.
    unsafe {
        let original: Numbers = std::mem::transmute(NUMBERS.load(Ordering::Acquire));
        if (parameter, offset) == (1, 0) && PICTURED.get().0 == this as usize {
            let given = std::slice::from_raw_parts(from.cast::<u32>(), count as usize);
            LAYER.set(is_layer(given) && settings().hud && screen::shows());
        }
        if (panes::NUMBERS..=MOST_NUMBERS).contains(&(count as usize)) && (parameter, offset) == (0, 0) && screen::shows()
            && let Some(moved) = panes::numbers(this, std::slice::from_raw_parts(from.cast::<u32>(), count as usize))
        {
            let mut all = [0u32; MOST_NUMBERS];
            std::ptr::copy_nonoverlapping(from.cast::<u32>(), all.as_mut_ptr(), count as usize);
            all[0] = moved;
            return original(this, parameter, count, all.as_ptr().cast(), offset);
        }
        if (PRESENT_NUMBERS..=MOST_NUMBERS).contains(&(count as usize)) && (parameter, offset) == (0, 0) && screen::shows() {
            let given = from.cast::<[u32; PRESENT_NUMBERS]>().read_unaligned();
            let mut in_the_middle = false;
            if given[1] == given[0].wrapping_add(1) {
                let mut last = LAID.lock().unwrap_or_else(|e| e.into_inner());
                last.0 = [given[10], given[11], given[4], given[5]].map(|n| f32::from_bits(n) as u32);
                in_the_middle = in_middle(last.0, last.1).is_some();
            }
            if !settings().hud {
                return original(this, parameter, count, from, offset);
            }
            let less = without(&given, in_the_middle);
            say(less.is_some(), std::slice::from_raw_parts(from.cast::<u32>(), count as usize));
            let (texture, format) = LAST.get();
            if let Some(less) = less
                && let Some(texture) = ID3D12Resource::from_raw_borrowed(&(texture as *mut c_void)) {
                *LEFT_OUT.lock().unwrap_or_else(|e| e.into_inner()) = Some((texture.clone(), DXGI_FORMAT(format)));
                let mut all = [0u32; MOST_NUMBERS];
                std::ptr::copy_nonoverlapping(from.cast::<u32>(), all.as_mut_ptr(), count as usize);
                all[..PRESENT_NUMBERS].copy_from_slice(&less);
                return original(this, parameter, count, all.as_ptr().cast(), offset);
            }
        }
        original(this, parameter, count, from, offset);
    }
}

type Copy = unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void);
static COPY: AtomicUsize = AtomicUsize::new(0);
/// The back buffers of the game's window, as far as they were presented.
static BACKS: [AtomicUsize; 8] = [const { AtomicUsize::new(0) }; 8];
/// Where the interface goes that is drawn over the picture, and the view to draw it.
static OURS: Mutex<Option<(ID3D12Resource, ID3D12DescriptorHeap)>> = Mutex::new(None);

thread_local! {
    /// The list that this thread copied a finished picture into a back buffer with, and that buffer.
    static PICTURED: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
    /// That list draws the interface next.
    static LAYER: Cell<bool> = const { Cell::new(false) };
}

/// `buffer` is the game's back buffer number `index`, and is presented now.
pub fn presents(index: u32, buffer: &ID3D12Resource) {
    BACKS[index as usize % BACKS.len()].store(buffer.as_raw() as usize, Ordering::Release);
    PICTURED.set((0, 0));
}

unsafe extern "system" fn copy(this: *mut c_void, to: *mut c_void, from: *mut c_void) {
    if BACKS.iter().any(|b| b.load(Ordering::Acquire) == to as usize) {
        PICTURED.set((this as usize, to as usize));
    }
    // SAFETY: what was there before us, with what it was called with.
    unsafe { std::mem::transmute::<usize, Copy>(COPY.load(Ordering::Acquire))(this, to, from) }
}

/// Whether these are the numbers of a plane drawn over the picture (`planes.rs` in the runners), as it is:
/// how bright white is and no flags (classic Tequila), and no correction (Vodka Continued); or light as it
/// is, white, no flags, not made narrower (Larp More Better).
// ponytail: with HDR it stays in the picture, as with `without`.
fn is_layer(given: &[u32]) -> bool {
    const AS_IT_IS: u32 = 1f32.to_bits();
    matches!(given, [_, 0] | [_, 0, 0] | [AS_IT_IS, _, 0, 0])
}

/// `list` sets `rect` as its scissors, and then draws. If that is the interface over the whole picture, it
/// goes into a picture of ours.
///
/// # Safety
/// `list` is open and this thread's.
pub unsafe fn layer(list: &ID3D12GraphicsCommandList, rect: &RECT) {
    if !LAYER.take() {
        return;
    }
    // SAFETY: by the caller; the back buffer lives while a list that uses it is recorded.
    let done = unsafe {
        (|| {
            let back = PICTURED.get().1 as *mut c_void;
            let desc = ID3D12Resource::from_raw_borrowed(&back).map(|b| b.GetDesc()).unwrap_or_default();
            // (Others have no room for how much the interface covers.)
            if !matches!(desc.Format, DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_B8G8R8A8_UNORM)
                || *rect != (RECT { left: 0, top: 0, right: desc.Width as i32, bottom: desc.Height as i32 })
            {
                return Ok(false);
            }
            let mut ours = OURS.lock().unwrap_or_else(|e| e.into_inner());
            if ours.as_ref().is_none_or(|(o, _)| { let o = o.GetDesc(); (o.Width, o.Height, o.Format) != (desc.Width, desc.Height, desc.Format) }) {
                *ours = Some(own(list, &desc)?);
            }
            let (texture, targets) = ours.as_ref().unwrap();
            let at = targets.GetCPUDescriptorHandleForHeapStart();
            let mut left_out = LEFT_OUT.lock().unwrap_or_else(|e| e.into_inner());
            if left_out.is_none() {
                list.ClearRenderTargetView(at, &[0.0; 4], None);
            }
            list.OMSetRenderTargets(1, Some(&at), false, None);
            *left_out = Some((texture.clone(), desc.Format));
            Result::Ok(true)
        })()
    };
    match done {
        Ok(true) => say(true, &[0; 3]),
        Ok(false) => said_once("the interface is drawn over a picture of another kind"),
        Err(e) => said_once(&format!("no picture for the interface: {e}")),
    }
}

/// A picture like a back buffer of `desc`, with a view to draw into it.
unsafe fn own(list: &ID3D12GraphicsCommandList, desc: &D3D12_RESOURCE_DESC) -> Result<(ID3D12Resource, ID3D12DescriptorHeap)> {
    let mut device: Option<ID3D12Device> = None;
    let mut made: Option<ID3D12Resource> = None;
    let near = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    // Drawn and read without a barrier: it is always in the common state between two submissions.
    let desc = D3D12_RESOURCE_DESC { Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET | D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS, ..*desc };
    let views = D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV, NumDescriptors: 1, ..Default::default() };
    // SAFETY: plain creations on a live list's device.
    unsafe {
        list.GetDevice(&mut device)?;
        let device = device.unwrap();
        device.CreateCommittedResource(&near, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut made)?;
        let made = made.unwrap();
        let targets: ID3D12DescriptorHeap = device.CreateDescriptorHeap(&views)?;
        device.CreateRenderTargetView(&made, None, targets.GetCPUDescriptorHandleForHeapStart());
        Ok((made, targets))
    }
}

/// Says in the log, once each, that the interface is apart, or how a present is that keeps it.
fn say(apart: bool, given: &[u32]) {
    static SAID: [AtomicBool; 2] = [const { AtomicBool::new(false) }; 2];
    let lays_it = given[1] == given[0].wrapping_add(1) && given[2] & 1 != 0;
    if (apart || lays_it) && !SAID[usize::from(apart)].swap(true, Ordering::Relaxed) {
        log(&if apart { "interface: apart from the picture".into() } else { format!("interface: a present keeps it in the picture: {given:x?}") });
    }
}

/// The interface that the present now going on left out.
pub fn left_out() -> Option<(ID3D12Resource, DXGI_FORMAT)> {
    LEFT_OUT.lock().unwrap_or_else(|e| e.into_inner()).take()
}

// --- Programs --------------------------------------------------------------------------------------

pub struct Pass {
    pub root: ID3D12RootSignature,
    pub program: ID3D12PipelineState,
}

/// A program for the card, with its root signature in it.
pub fn pass(device: &ID3D12Device, source: &str) -> Result<Pass> {
    let code = screen::compiled(source, s!("main"), s!("cs_5_1"))?;
    // SAFETY: the code lives through the calls.
    unsafe {
        let root: ID3D12RootSignature = device.CreateRootSignature(0, screen::bytes(&code))?;
        let mut desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: ManuallyDrop::new(Some(root.clone())),
            CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.GetBufferPointer(), BytecodeLength: code.GetBufferSize() },
            ..Default::default()
        };
        let program = device.CreateComputePipelineState(&desc);
        ManuallyDrop::drop(&mut desc.pRootSignature);
        Ok(Pass { root, program: program? })
    }
}

/// `read`: the processor reads it, and the card only copies into it.
pub fn buffer(device: &ID3D12Device, bytes: u64, read: bool) -> Result<ID3D12Resource> {
    if read {
        buffer_in(device, bytes, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST)
    } else {
        buffer_in(device, bytes, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COMMON)
    }
}

pub fn buffer_in(device: &ID3D12Device, bytes: u64, kind: D3D12_HEAP_TYPE, flags: D3D12_RESOURCE_FLAGS, state: D3D12_RESOURCE_STATES) -> Result<ID3D12Resource> {
    let heap = D3D12_HEAP_PROPERTIES { Type: kind, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: bytes,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: flags,
        ..Default::default()
    };
    let mut made = None;
    // SAFETY: a plain creation with descriptions that live as long as the call.
    unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut made)? };
    Ok(made.unwrap())
}

/// Views, used in turn: each lasts until its list has run.
pub struct Views {
    pub heap: ID3D12DescriptorHeap,
    device: ID3D12Device,
    next: u32,
}
const VIEWS: u32 = 16;

impl Views {
    pub fn new(device: &ID3D12Device) -> Result<Self> {
        let desc = D3D12_DESCRIPTOR_HEAP_DESC {
            Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
            NumDescriptors: VIEWS,
            Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
            NodeMask: 0,
        };
        // SAFETY: a plain creation.
        Ok(Self { heap: unsafe { device.CreateDescriptorHeap(&desc)? }, device: device.clone(), next: 0 })
    }

    pub fn of(&mut self, texture: &ID3D12Resource, format: DXGI_FORMAT) -> D3D12_GPU_DESCRIPTOR_HANDLE {
        self.next = (self.next + 1) % VIEWS;
        // SAFETY: a slot of our heap, and a live texture.
        unsafe {
            let at = self.next * self.device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
            let place = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: self.heap.GetCPUDescriptorHandleForHeapStart().ptr + at as usize };
            self.device.CreateShaderResourceView(texture, Some(&viewed(format)), place);
            D3D12_GPU_DESCRIPTOR_HANDLE { ptr: self.heap.GetGPUDescriptorHandleForHeapStart().ptr + u64::from(at) }
        }
    }
}

impl Views {
    /// A view for programs that write into `texture`.
    fn written(&mut self, texture: &ID3D12Resource) -> D3D12_GPU_DESCRIPTOR_HANDLE {
        self.next = (self.next + 1) % VIEWS;
        // SAFETY: a slot of our heap, and a live texture.
        unsafe {
            let at = self.next * self.device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
            let place = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: self.heap.GetCPUDescriptorHandleForHeapStart().ptr + at as usize };
            self.device.CreateUnorderedAccessView(texture, None, None, place);
            D3D12_GPU_DESCRIPTOR_HANDLE { ptr: self.heap.GetGPUDescriptorHandleForHeapStart().ptr + u64::from(at) }
        }
    }
}

/// A view of a plain texture.
pub fn viewed(format: DXGI_FORMAT) -> D3D12_SHADER_RESOURCE_VIEW_DESC {
    D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: format,
        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_SRV { MipLevels: 1, ..Default::default() } },
    }
}

fn wait() -> [D3D12_RESOURCE_BARRIER; 1] {
    [D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
        Anonymous: D3D12_RESOURCE_BARRIER_0 { UAV: ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER::default()) },
        ..Default::default()
    }]
}

// --- The scene's distances -------------------------------------------------------------------------

const DISTANCES: &str = r#"
#define RS "RootConstants(num32BitConstants=4, b0), DescriptorTable(SRV(t0)), UAV(u0)"
cbuffer Look : register(b0) { float2 PerMetre; uint2 Size; };
Texture2D<float> Depths : register(t0);
RWByteAddressBuffer Cells : register(u0);
[RootSignature(RS)]
[numthreads(8, 4, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    float nearest = 1e-6;
    uint hidden = 0;
    [loop] for (int i = 0; i < 64; ++i) {
        float2 uv = (float2(id.xy) + (float2(i & 7, i >> 3) + 0.5) / 8.0) / float2(120.0, 68.0);
        float depth = Depths.Load(int3(uv * float2(Size), 0));
        // (Where the title draws nothing, depth can be that of the nearest there is, which is no thing.)
        if (depth > 0.9999) hidden = 1;
        else nearest = max(nearest, PerMetre.x + PerMetre.y * depth);
    }
    // The last bit is no distance: it says that there was such a place, for the log.
    Cells.Store((id.y * 120 + id.x) * 4, (asuint(1.0 / nearest) & ~1u) | hidden);
}"#;

/// One over the distance in metres for each place of the depth, for the fast way.
const PLANE: &str = r#"
#define RS "RootConstants(num32BitConstants=6, b0), DescriptorTable(SRV(t0)), DescriptorTable(UAV(u0))"
cbuffer Look : register(b0) { float2 PerMetre; uint2 Size; uint2 Whole; };
Texture2D<float> Depths : register(t0);
RWTexture2D<float> Plane : register(u0);
[RootSignature(RS)]
[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    float depth = Depths.Load(int3((float2(id.xy) + 0.5) / float2(Whole) * float2(Size), 0));
    Plane[id.xy] = depth > 0.9999 ? 0.0 : max(PerMetre.x + PerMetre.y * depth, 0.0);
}"#;

/// The picture of that. It is as large as the title's depth, of which only a part can be used.
struct Plane {
    pass: Pass,
    texture: ID3D12Resource,
    size: [u32; 2],
    /// The one before, which lists on their way can still use.
    _old: Option<ID3D12Resource>,
}

/// # Safety
/// As [`sees`].
unsafe fn plane(
    list: &ID3D12GraphicsCommandList,
    device: &ID3D12Device,
    made: &mut Option<Plane>,
    views: &mut Views,
    depth: D3D12_GPU_DESCRIPTOR_HANDLE,
    look: [u32; 6],
) -> Result<()> {
    let whole = [look[4], look[5]];
    if made.as_ref().is_none_or(|p| p.size != whole) {
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: whole[0].into(),
            Height: whole[1],
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_R32_FLOAT,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            // With the second one it needs no barriers between lists: it is common again after each.
            Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS | D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS,
            ..Default::default()
        };
        let mut texture = None;
        // SAFETY: a plain creation with descriptions that live as long as the call.
        unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut texture)? };
        let old = made.take();
        let (program, old) = match old {
            Some(p) => (p.pass, Some(p.texture)),
            None => (pass(device, PLANE)?, None),
        };
        *made = Some(Plane { pass: program, texture: texture.unwrap(), size: whole, _old: old });
    }
    let plane = made.as_ref().unwrap();
    let to = views.written(&plane.texture);
    // SAFETY: by the caller; the heap of `views` is bound.
    unsafe {
        list.SetComputeRootSignature(&plane.pass.root);
        list.SetPipelineState(&plane.pass.program);
        list.SetComputeRoot32BitConstants(0, 6, look.as_ptr().cast(), 0);
        list.SetComputeRootDescriptorTable(1, depth);
        list.SetComputeRootDescriptorTable(2, to);
        list.Dispatch(whole[0].div_ceil(8), whole[1].div_ceil(8), 1);
    }
    Ok(())
}

struct Scene {
    pass: Pass,
    plane: Option<Plane>,
    views: Views,
    cells: ID3D12Resource,
    /// The same for the processor.
    read: ID3D12Resource,
}
// SAFETY: D3D12 objects belong to no thread, and `SCENE` lets in one at a time.
unsafe impl Send for Scene {}
static SCENE: Mutex<Option<Scene>> = Mutex::new(None);
/// One over the distance in metres is the first and the second times the depth.
static PER_METRE: Mutex<[f32; 2]> = Mutex::new([0.0; 2]);
/// The distances are those of the pair that is drawn now.
static FRESH: AtomicBool = AtomicBool::new(false);
/// How many presents there were when they were measured.
static SEEN_AT: AtomicU64 = AtomicU64::new(0);
/// They are too old after this many more. (Frame generation presents up to four times for a picture.)
const OLD: u64 = 12;

fn fresh() -> bool {
    FRESH.load(Ordering::Acquire) && screen::presents().wrapping_sub(SEEN_AT.load(Ordering::Acquire)) <= OLD
}

/// A new pair begins, with this projection: its depth is `-of_z + step / distance`. The picture's own
/// depth is 1 at the nearest always, but the title's cameras have 1 at the farthest: that is turned.
pub fn begins(of_z: f32, step: f32) {
    forget();
    lens(of_z, step);
}

/// Nothing is known of the picture that is drawn now, as in a menu: it has no lens.
pub fn forget() {
    FRESH.store(false, Ordering::Release);
    *PER_METRE.lock().unwrap_or_else(|e| e.into_inner()) = [0.0; 2];
}

/// Whether the picture that is drawn now has a lens.
pub fn has_lens() -> bool {
    PER_METRE.lock().unwrap_or_else(|e| e.into_inner())[1] != 0.0
}

/// The same projection as in [`begins`], but what is known stays: the pictures of the fast way overlap.
pub fn lens(of_z: f32, step: f32) {
    *PER_METRE.lock().unwrap_or_else(|e| e.into_inner()) = per_metre(of_z, step);
}

fn per_metre(of_z: f32, step: f32) -> [f32; 2] {
    if step.abs() < 1e-9 {
        [0.0; 2]
    } else if of_z < -0.5 {
        [(1.0 + of_z) / step, -1.0 / step]
    } else {
        [of_z / step, 1.0 / step]
    }
}

/// Records on `list` how far the things are that the left eye sees, by its `depth`, of which the part
/// `size` is used. `fast`: also for each place, see [`nearness`]. It leaves other programs and heaps bound
/// than there were.
///
/// # Safety
/// An open list that can compute; `depth` can be read by its programs and lives until it has run.
pub unsafe fn sees(list: &ID3D12GraphicsCommandList, depth: &ID3D12Resource, size: [u32; 2], fast: bool) -> std::result::Result<(), String> {
    let per_metre = *PER_METRE.lock().unwrap_or_else(|e| e.into_inner());
    if per_metre[1] == 0.0 {
        return Err("no projection".into());
    }
    // SAFETY: by the caller; the rest is ours and stays.
    unsafe {
        let desc = depth.GetDesc();
        let format = match desc.Format {
            DXGI_FORMAT_R32_TYPELESS | DXGI_FORMAT_D32_FLOAT | DXGI_FORMAT_R32_FLOAT => DXGI_FORMAT_R32_FLOAT,
            DXGI_FORMAT_R32G8X24_TYPELESS | DXGI_FORMAT_D32_FLOAT_S8X24_UINT => DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS,
            DXGI_FORMAT_R24G8_TYPELESS | DXGI_FORMAT_D24_UNORM_S8_UINT => DXGI_FORMAT_R24_UNORM_X8_TYPELESS,
            DXGI_FORMAT_R16_TYPELESS | DXGI_FORMAT_D16_UNORM | DXGI_FORMAT_R16_UNORM => DXGI_FORMAT_R16_UNORM,
            other => return Err(format!("a depth of format {}", other.0)),
        };
        let mut scene = SCENE.lock().unwrap_or_else(|e| e.into_inner());
        if scene.is_none() {
            let mut device: Option<ID3D12Device> = None;
            depth.GetDevice(&mut device).map_err(|e| e.to_string())?;
            let device = device.ok_or("no device")?;
            let make = || Ok::<_, windows::core::Error>(Scene { pass: pass(&device, DISTANCES)?, plane: None, views: Views::new(&device)?, cells: buffer(&device, COUNT * 4, false)?, read: buffer(&device, COUNT * 4, true)? });
            *scene = Some(make().map_err(|e| e.to_string())?);
        }
        let scene = scene.as_mut().unwrap();
        let table = scene.views.of(depth, format);
        let whole = [desc.Width as u32, desc.Height];
        let size = [0, 1].map(|i| if size[i] == 0 { whole[i] } else { size[i].min(whole[i]) });
        let look = [per_metre[0].to_bits(), per_metre[1].to_bits(), size[0], size[1]];
        list.SetDescriptorHeaps(&[Some(scene.views.heap.clone())]);
        list.SetComputeRootSignature(&scene.pass.root);
        list.SetPipelineState(&scene.pass.program);
        list.SetComputeRoot32BitConstants(0, 4, look.as_ptr().cast(), 0);
        list.SetComputeRootDescriptorTable(1, table);
        list.SetComputeRootUnorderedAccessView(2, scene.cells.GetGPUVirtualAddress());
        list.Dispatch(CELLS[0] / 8, CELLS[1] / 4, 1);
        let (written, copied) = (D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE);
        list.ResourceBarrier(&[screen::barrier(&scene.cells, written, copied)]);
        list.CopyResource(&scene.read, &scene.cells);
        list.ResourceBarrier(&[screen::barrier(&scene.cells, copied, written)]);
        if fast {
            let mut device: Option<ID3D12Device> = None;
            depth.GetDevice(&mut device).map_err(|e| e.to_string())?;
            let look = [look[0], look[1], look[2], look[3], whole[0], whole[1]];
            plane(list, &device.ok_or("no device")?, &mut scene.plane, &mut scene.views, table, look).map_err(|e| format!("fast: {e}"))?;
        }
    }
    SEEN_AT.store(screen::presents(), Ordering::Release);
    if !FRESH.swap(true, Ordering::AcqRel) {
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Ordering::Relaxed) {
            log("interface: the distances of things are measured");
        }
    }
    Ok(())
}

/// The distances of the pair that is drawn now, if there are any.
pub fn distances() -> Option<ID3D12Resource> {
    let scene = SCENE.lock().unwrap_or_else(|e| e.into_inner());
    fresh().then(|| scene.as_ref().map(|s| s.cells.clone())).flatten()
}

/// One over the distance for each place of the picture, if the fast way measured it.
pub fn nearness() -> Option<ID3D12Resource> {
    let scene = SCENE.lock().unwrap_or_else(|e| e.into_inner());
    fresh().then(|| scene.as_ref()?.plane.as_ref().map(|p| p.texture.clone())).flatten()
}

/// How far the near things of this pair are, once the card is done with its left eye: what is nearer
/// takes up a thirtieth of the picture, so a leaf or a spark does not count.
pub fn nearest() -> Option<f32> {
    let scene = SCENE.lock().unwrap_or_else(|e| e.into_inner());
    let read = &scene.as_ref().filter(|_| fresh())?.read;
    let mut cells = [0f32; COUNT as usize];
    read_back(read, &mut cells)?;
    static PAIRS: AtomicUsize = AtomicUsize::new(0);
    if PAIRS.fetch_add(1, Ordering::Relaxed) % 600 == 100 {
        let hidden = cells.iter().filter(|c| c.to_bits() & 1 == 1).count();
        cells.sort_unstable_by(f32::total_cmp);
        let [least, some, tenth, half] = [0, 30, 10, 2].map(|n| if n == 0 { cells[0] } else { cells[cells.len() / n] });
        log(&format!("interface: things are {least:.2} m away or more, a thirtieth of the picture up to {some:.2}, a tenth {tenth:.2}, half {half:.2}; {hidden} of {COUNT} cells have a place without a distance"));
    }
    let near = *cells.select_nth_unstable_by(COUNT as usize / 30, f32::total_cmp).1;
    (near.is_finite() && near > 0.0).then_some(near)
}

/// What the card copied into `from`, a buffer for the processor of at least that size.
pub fn read_back(from: &ID3D12Resource, to: &mut [f32]) -> Option<()> {
    // SAFETY: the buffers here and in `fault` are as large, and the card is done with them.
    unsafe {
        let mut at = std::ptr::null_mut();
        from.Map(0, None, Some(&mut at)).ok()?;
        std::ptr::copy_nonoverlapping(at.cast(), to.as_mut_ptr(), to.len());
        from.Unmap(0, Some(&D3D12_RANGE::default()));
    }
    Some(())
}

// --- The things of the interface -------------------------------------------------------------------

/// Times the cells of a thing pass their number on: it reaches twice as many cells sideways.
const SPREADS: usize = 20;
/// Time over which a shown distance follows the seen one, in milliseconds.
const FOLLOW_MS: f32 = 80.0;

const THINGS: &str = r#"
#define RS "RootConstants(num32BitConstants=2, b0), DescriptorTable(SRV(t0)), SRV(t1), UAV(u0), UAV(u1), UAV(u2)"
cbuffer Look : register(b0) {
    uint stage;
    float follow; // the part of the way to a new distance that this frame goes
};
Texture2D<float4> face : register(t0); // the interface, transparent where it has nothing
ByteAddressBuffer scene : register(t1); // the left eye's nearest distances
RWByteAddressBuffer things : register(u0); // a cell's thing, then what is known of each thing
RWByteAddressBuffer shown : register(u1); // a cell's distance, 0: in the screen
RWByteAddressBuffer before : register(u2); // the same of the last frame

static const int2 CELLS = int2(120, 68);
static const uint COUNT = 120 * 68;
static const uint COVERED = COUNT * 28, PINNED = COVERED + 4; // counts of cells and things

uint cell(int2 c) { c = clamp(c, 0, CELLS - 1); return uint(c.y * CELLS.x + c.x) * 4; }
// Left, right, top, bottom, nearest distance, shown distance.
uint known(uint thing) { return COUNT * 4 + (thing - 1) * 24; }

float shown_before(float2 middle) {
    float best = 1e9, z = 0.0;
    [loop] for (int y = -3; y <= 3; ++y) [loop] for (int x = -4; x <= 4; ++x) {
        int2 c = int2(middle) + int2(x, y);
        if (any(c < 0) || any(c >= CELLS)) continue;
        float old = asfloat(before.Load(cell(c)));
        float off = length(float2(x, y));
        if (old > 0.0 && off < best) { best = off; z = old; }
    }
    return z;
}

[RootSignature(RS)]
[numthreads(8, 4, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    int2 c = int2(id.xy);
    uint at = cell(c), index = at / 4 + 1;
    if (stage == 0) {
        uint2 size;
        face.GetDimensions(size.x, size.y);
        float most = 0.0, lit = 0.0;
        [loop] for (int i = 0; i < 64; ++i) {
            float2 uv = (float2(c) + (float2(i & 7, i >> 3) + 0.5) / 8.0) / float2(CELLS);
            float4 texel = face.Load(int3(uv * float2(size), 0));
            most = max(most, texel.a);
            lit = max(lit, max(texel.r, max(texel.g, texel.b)));
        }
        // Loading pictures have colour without alpha.
        if (max(most, lit) > 0.04) things.InterlockedAdd(COVERED, 1);
        things.Store(at, most > 0.04 ? index : 0);
        things.Store4(known(index), uint4(1000, 0, 1000, 0));
        things.Store2(known(index) + 16, uint2(0x7f7fffff, 0));
    } else if (stage == 1) {
        uint mine = things.Load(at);
        if (mine == 0) return;
        [loop] for (int y = -1; y <= 1; ++y) [loop] for (int x = -2; x <= 2; ++x) {
            int2 n = c + int2(x, y);
            if (all(n >= 0) && all(n < CELLS)) mine = max(mine, things.Load(cell(n)));
        }
        things.Store(at, mine);
    } else if (stage == 2) {
        uint thing = things.Load(at);
        if (thing == 0) return;
        uint to = known(thing);
        things.InterlockedMin(to, uint(c.x));
        things.InterlockedMax(to + 4, uint(c.x));
        things.InterlockedMin(to + 8, uint(c.y));
        things.InterlockedMax(to + 12, uint(c.y));
        // Distances above 0 are in order as their bits are.
        things.InterlockedMin(to + 16, scene.Load(at));
    } else if (stage == 3) {
        uint4 box = things.Load4(known(index));
        if (box.x > box.y) return;
        float z = asfloat(things.Load(known(index) + 16));
        float2 middle = (float2(box.xz) + float2(box.yw) + 1.0) * 0.5, place = middle / float2(CELLS);
        bool small = box.y - box.x < 30 && box.w - box.z < 10;
        bool edge = place.y < 0.06 || place.y > 0.9 || (place.x < 0.28 && place.y > 0.65)
            || (place.x > 0.75 && place.y < 0.14) || (place.x > 0.8 && place.y > 0.8);
        if (!small || edge || !(z > 0.0)) return;
        z = clamp(z, 0.3, 1000.0);
        float old = shown_before(middle);
        if (old > 0.0) {
            // A small change is left, so what stands still stays still.
            float way = log(z / old);
            z = abs(way) < 0.03 ? old : old * exp(way * follow);
        }
        things.Store(known(index) + 20, asuint(z));
        things.InterlockedAdd(PINNED, 1);
    } else if (stage == 4) {
        uint thing = things.Load(at);
        bool picture = things.Load(COVERED) > COUNT / 5 || things.Load(PINNED) > 32;
        shown.Store(at, thing == 0 || picture ? 0 : things.Load(known(thing) + 20));
    } else if (index == 1) {
        things.Store2(COVERED, uint2(0, 0)); // for the next frame
    }
}"#;

/// Finds the things in the interface and how far away each is to be.
pub struct Things {
    pass: Pass,
    views: Views,
    things: ID3D12Resource,
    shown: [ID3D12Resource; 2],
    turn: usize,
    at: Option<Instant>,
}

impl Things {
    pub fn new(device: &ID3D12Device) -> Result<Self> {
        Ok(Self {
            pass: pass(device, THINGS)?,
            views: Views::new(device)?,
            things: buffer(device, COUNT * 28 + 8, false)?,
            shown: [buffer(device, COUNT * 4, false)?, buffer(device, COUNT * 4, false)?],
            turn: 0,
            at: None,
        })
    }

    /// The buffer of the last distances found.
    pub fn shown(&self) -> &ID3D12Resource {
        &self.shown[self.turn]
    }

    /// The part of the way that shown distances go now.
    pub fn follow(&mut self) -> f32 {
        let ms = self.at.replace(Instant::now()).map_or(0.0, |at| at.elapsed().as_secs_f32() * 1000.0);
        (ms / FOLLOW_MS).clamp(0.0, 1.0)
    }

    /// Records the finding; [`Self::shown`] is what comes of it, still written to by programs.
    ///
    /// # Safety
    /// An open list; `face` and `scene` can be read by its programs and live until it has run.
    pub unsafe fn find(&mut self, list: &ID3D12GraphicsCommandList, face: (&ID3D12Resource, DXGI_FORMAT), scene: &ID3D12Resource, follow: f32) {
        self.turn ^= 1;
        let table = self.views.of(face.0, face.1);
        // SAFETY: by the caller; the rest is ours and stays.
        unsafe {
            list.SetDescriptorHeaps(&[Some(self.views.heap.clone())]);
            list.SetComputeRootSignature(&self.pass.root);
            list.SetPipelineState(&self.pass.program);
            list.SetComputeRootDescriptorTable(1, table);
            list.SetComputeRootShaderResourceView(2, scene.GetGPUVirtualAddress());
            for (i, buffer) in (3..).zip([&self.things, &self.shown[self.turn], &self.shown[self.turn ^ 1]]) {
                list.SetComputeRootUnorderedAccessView(i, buffer.GetGPUVirtualAddress());
            }
            for stage in [0u32].into_iter().chain([1; SPREADS]).chain([2, 3, 4, 5]) {
                let look = [stage, follow.to_bits()];
                list.SetComputeRoot32BitConstants(0, 2, look.as_ptr().cast(), 0);
                list.Dispatch(CELLS[0] / 8, CELLS[1] / 4, 1);
                list.ResourceBarrier(&wait());
            }
        }
    }
}

/// Says once in the log why markers have no depth.
pub fn said_once(why: &str) {
    static SAID: AtomicBool = AtomicBool::new(false);
    if !SAID.swap(true, Ordering::Relaxed) {
        log(&format!("interface: markers stay in the screen: {why}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;

    #[test]
    fn both_kinds_of_projection_give_the_same_distance() {
        let (near, far) = (0.05f32, 5000.0f32);
        let picture = |metres: f32| (near / metres * far - near) / (far - near);
        for (of_z, step) in [(near / (far - near), near * far / (far - near)), (-far / (far - near), -near * far / (far - near))] {
            let [a, b] = per_metre(of_z, step);
            for metres in [0.3f32, 2.0, 40.0] {
                let got = 1.0 / (a + b * picture(metres));
                assert!((got / metres - 1.0).abs() < 0.01, "{got} {metres} {of_z}");
            }
        }
    }

    #[test]
    fn only_a_plain_present_loses_its_interface() {
        let one = 1f32.to_bits();
        let present = [6, 7, 1, 0, 1920f32.to_bits(), 1080f32.to_bits(), one, one, 0, 0, 0, 0, one, 0, 0, 203f32.to_bits(), 0];
        let mut less = present;
        less[2] = 0;
        assert_eq!(without(&present, false), Some(less));
        assert_eq!(without(&less, false), None, "there is none");
        // As Tequila 0.7.2 gave them in the game: three more follow, for the tint.
        let game = [0, 1, 1, 0, 0x44f00000, 0x44870000, 0x3f800000, 0x3f800000, 0, 0, 0, 0, 0x3f800000, 0, 0, 0x434b0000, 0];
        assert!(without(&game, false).is_some_and(|less| less[2] == 0));
        // As SUSPECT 3.1.1 gave them in the game, in a window as wide as two pictures.
        let mut game = game;
        game[10] = 0x44700000;
        assert_eq!(without(&game, false), None);
        assert!(without(&game, true).is_some_and(|less| less[2] == 0 && less[10] == game[10]));
        for (i, other) in [(1, 9), (2, 5), (3, one), (7, 0.75f32.to_bits()), (8, one), (10, one), (12, 2f32.to_bits())] {
            let mut given = present;
            given[i] = other;
            assert_eq!(without(&given, false), None, "{i}");
        }
    }

    #[test]
    fn only_a_picture_in_the_middle_is_cut_out() {
        let glasses = (3840, 1080);
        assert_eq!(in_middle([960, 0, 1920, 1080], glasses), Some([960, 0, 1920, 1080]));
        assert_eq!(in_middle([440, 0, 2560, 1440], (3440, 1440)), Some([440, 0, 2560, 1440]));
        assert_eq!(in_middle([0, 60, 1920, 1080], (1920, 1200)), Some([0, 60, 1920, 1080]));
        // It fills the window; it is to be made larger; it lies at a side; it is larger; nobody said.
        for laid in [[0, 0, 3840, 1080], [0, 0, 1920, 1080], [100, 0, 1920, 1080], [960, 0, 3840, 1080], [u32::MAX; 4], [0; 4]] {
            assert_eq!(in_middle(laid, glasses), None, "{laid:?}");
        }
    }

    struct Bench {
        device: ID3D12Device,
        queue: ID3D12CommandQueue,
        allocator: ID3D12CommandAllocator,
        list: ID3D12GraphicsCommandList,
        views: ID3D12DescriptorHeap,
    }

    impl Bench {
        unsafe fn new() -> Self {
            unsafe {
                let mut device: Option<ID3D12Device> = None;
                D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device).unwrap();
                let device = device.unwrap();
                let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
                let heap = D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV, NumDescriptors: 1, ..Default::default() };
                Self {
                    queue: device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC::default()).unwrap(),
                    list: device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).unwrap(),
                    views: device.CreateDescriptorHeap(&heap).unwrap(),
                    allocator,
                    device,
                }
            }
        }

        /// A texture of cells of 8 texels, with `ground` and rectangles of cells in a colour.
        unsafe fn texture(&self, format: DXGI_FORMAT, ground: [f32; 4], parts: &[([i32; 4], [f32; 4])]) -> ID3D12Resource {
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: u64::from(CELLS[0] * 8),
                Height: CELLS[1] * 8,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: format,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
                ..Default::default()
            };
            let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
            unsafe {
                let mut made: Option<ID3D12Resource> = None;
                self.device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_RENDER_TARGET, None, &mut made).unwrap();
                let made = made.unwrap();
                let at = self.views.GetCPUDescriptorHandleForHeapStart();
                self.device.CreateRenderTargetView(&made, None, at);
                self.list.ClearRenderTargetView(at, &ground, None);
                for ([x, y, w, h], colour) in parts {
                    let part = RECT { left: x * 8, top: y * 8, right: (x + w) * 8, bottom: (y + h) * 8 };
                    self.list.ClearRenderTargetView(at, colour, Some(&[part]));
                }
                self.list.ResourceBarrier(&[screen::barrier(&made, D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_COMMON)]);
                made
            }
        }

        /// Runs what is recorded; then the numbers of each buffer, one for a cell.
        unsafe fn run(&self, of: &[ID3D12Resource]) -> Vec<Vec<f32>> {
            unsafe {
                let outs: Vec<ID3D12Resource> = of
                    .iter()
                    .map(|from| {
                        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
                        let desc = D3D12_RESOURCE_DESC { Flags: D3D12_RESOURCE_FLAG_NONE, Width: COUNT * 4, ..from.GetDesc() };
                        let mut out: Option<ID3D12Resource> = None;
                        self.device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut out).unwrap();
                        let out = out.unwrap();
                        self.list.ResourceBarrier(&[screen::barrier(from, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
                        self.list.CopyBufferRegion(&out, 0, from, 0, COUNT * 4);
                        out
                    })
                    .collect();
                self.list.Close().unwrap();
                self.queue.ExecuteCommandLists(&[Some(self.list.cast().unwrap())]);
                let fence: ID3D12Fence = self.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
                self.queue.Signal(&fence, 1).unwrap();
                fence.SetEventOnCompletion(1, Default::default()).unwrap();
                self.device.GetDeviceRemovedReason().unwrap();
                self.allocator.Reset().unwrap();
                self.list.Reset(&self.allocator, None).unwrap();
                outs.iter()
                    .map(|out| {
                        let mut at = std::ptr::null_mut();
                        out.Map(0, None, Some(&mut at)).unwrap();
                        std::slice::from_raw_parts(at as *const f32, COUNT as usize).to_vec()
                    })
                    .collect()
            }
        }
    }

    /// On the real card: distances from a depth, then an interface with a crosshair, a marker of two
    /// parts with a gap, the money at the top right and a large panel. Only the first two get a
    /// distance, the nearest under them, and follow a new one by the part asked for. A picture or a
    /// menu gets none, and the interface after it has its things again.
    #[test]
    fn small_things_get_the_distance_of_what_they_cover() {
        // SAFETY: plain D3D12; everything lives until the card is done.
        unsafe {
            let bench = Bench::new();
            let depth_of = |metres: f32| [0.1 / metres + 0.001, 0.0, 0.0, 0.0];
            begins(-0.001, 0.1);
            assert!(distances().is_none(), "nothing was measured yet");
            let scenes = [2.0, 8.0].map(|word| {
                let parts = [([60, 34, 1, 1], depth_of(5.0)), ([90, 41, 1, 1], depth_of(word))];
                let depth = bench.texture(DXGI_FORMAT_R32_FLOAT, depth_of(20.0), &parts);
                sees(&bench.list, &depth, [CELLS[0] * 8, CELLS[1] * 8], false).unwrap();
                let cells = distances().unwrap();
                let seen = bench.run(&[cells.clone()]).remove(0);
                let at = |x: usize, y: usize| seen[y * 120 + x];
                for (got, meant) in [(at(60, 34), 5.0), (at(90, 41), word), (at(0, 0), 20.0), (at(119, 67), 20.0)] {
                    assert!((got / meant - 1.0).abs() < 1e-3, "{got} {meant}");
                }
                // (A copy: the next ones go into the same buffer.)
                let kept = buffer(&bench.device, COUNT * 4, false).unwrap();
                bench.list.CopyResource(&kept, &cells);
                bench.run(&[]);
                kept
            });
            let half = [0.5; 4];
            let parts = [
                ([59, 33, 2, 2], half),    // the crosshair
                ([80, 40, 2, 2], half),    // a key
                ([83, 40, 8, 2], half),    // and its word
                ([108, 2, 10, 2], half),   // the money
                ([10, 10, 40, 20], half),  // a panel
            ];
            let dark = [0.1, 0.1, 0.1, 1.0];
            let format = DXGI_FORMAT_R8G8B8A8_UNORM;
            let face = bench.texture(format, [0.0; 4], &parts);
            let picture = bench.texture(format, [0.5, 0.5, 0.5, 0.0], &parts[..3]);
            // The title's menu: a panel down the left side, with a row beside it, over the live world.
            let menu = bench.texture(format, [0.0; 4], &[([0, 0, 33, 68], dark), ([33, 20, 1, 4], dark), parts[0]]);
            let mut things = Things::new(&bench.device).unwrap();
            for (scene, face, word) in [(0, &face, 2.0), (1, &face, 4.0), (0, &picture, 0.0), (0, &menu, 0.0), (0, &face, 2.0f32)] {
                things.find(&bench.list, (face, format), &scenes[scene], 0.5);
                let cells = bench.run(&[things.shown().clone()]).remove(0);
                if word == 0.0 {
                    assert!(cells.iter().all(|z| *z == 0.0), "a picture is cut up");
                    continue;
                }
                let at = |x: usize, y: usize| cells[y * 120 + x];
                assert!((at(59, 33) - 5.0).abs() < 0.01 && at(60, 34) == at(59, 33), "crosshair {}", at(59, 33));
                assert!((at(80, 40) - word).abs() < 0.01 && at(90, 41) == at(80, 40), "marker {} {}", at(80, 40), at(90, 41));
                assert_eq!(cells.iter().filter(|z| **z > 0.0).count(), 4 + 4 + 16, "the rest stays in the screen");
            }
            begins(0.0, 0.1);
            assert!(distances().is_none(), "those are of the pair before");
        }
    }
}
