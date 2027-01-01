//! The pictures: what the game presents is kept for each eye, and both are shown side by side in a
//! window of ours over the game's. The game's own window, its size and its presents stay as they are.
//!
//! The order of the hooks (factory, swap chain, present) is the one of VI-vr-port
//! (`crates/vi-vr-proxy/src/d3d12_hooks.rs`, GPL-3.0-or-later).

use std::cell::Cell;
use std::ffi::c_void;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HANDLE, HWND, RECT};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, ID3DBlob};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::{GUID, HRESULT, Interface, Result, s, w};

use crate::{hook, interface, log, panel, panes, scene, settings, squeezed};

static PASS: AtomicU32 = AtomicU32::new(2);
static PRESENTS: AtomicU64 = AtomicU64::new(0);
/// Pairs shown, for the second DLSS history: it is old if it missed one.
static PAIRS: AtomicU64 = AtomicU64::new(0);
/// Pictures shown, each for both eyes.
pub static PICTURES: AtomicU64 = AtomicU64::new(0);
/// The card can still read the menu's last picture while the next one is written.
const PANELS: usize = 3;

/// Where the menu's picture of this turn lies in its buffer.
fn panel_place(turn: u32) -> usize {
    turn as usize % PANELS * panel::MOST
}

/// The game's window, and ours once it is there.
static GAME_WINDOW: AtomicIsize = AtomicIsize::new(0);
pub static OUR_WINDOW: AtomicIsize = AtomicIsize::new(0);
/// Whether our window is on the screen.
pub static SHOWN: AtomicBool = AtomicBool::new(false);
/// Asks for a file with the next picture.
pub static SHOT: AtomicBool = AtomicBool::new(false);

/// The eye the draw lists run for, or `None`: they run once, for one picture.
pub fn pass() -> Option<u32> {
    Some(PASS.load(Ordering::Acquire)).filter(|&eye| eye < 2)
}

pub fn set_pass(eye: Option<u32>) {
    PASS.store(eye.unwrap_or(2), Ordering::Release);
}

pub fn presents() -> u64 {
    PRESENTS.load(Ordering::Acquire)
}

pub fn pairs() -> u64 {
    PAIRS.load(Ordering::Acquire)
}

pub fn game_window() -> HWND {
    HWND(GAME_WINDOW.load(Ordering::Acquire) as _)
}

/// Whether our window is there to see and works.
pub fn shows() -> bool {
    SHOWN.load(Ordering::Acquire) && !FAILED.load(Ordering::Relaxed)
}

/// Whether frames are to be drawn twice: 3D is on, and the picture has a place to go.
pub fn twice_wanted() -> bool {
    settings().on && shows()
}

// --- The hooks -------------------------------------------------------------------------------------

static CREATE: AtomicUsize = AtomicUsize::new(0);
static PRESENT: AtomicUsize = AtomicUsize::new(0);
static PRESENT1: AtomicUsize = AtomicUsize::new(0);
static EXECUTE: AtomicUsize = AtomicUsize::new(0);
/// The game's swap chains, by address, with the queue each presents on.
static CHAINS: Mutex<Vec<(usize, ID3D12CommandQueue)>> = Mutex::new(Vec::new());
/// The queues that were given work since the card was last waited for.
static BUSY: Mutex<Vec<ID3D12CommandQueue>> = Mutex::new(Vec::new());

/// What ReShade's objects answer with the true object that they stand for.
const UNWRAPPED: GUID = GUID::from_u128(0x7F2C9A11_3B4E_4D6A_812F_5E9CD37A1B42);

/// The true object behind `object`, if ReShade put one of its own around it.
fn unwrapped<T: Interface>(object: &T) -> Option<T> {
    let mut inner = std::ptr::null_mut();
    // SAFETY: the plain question of every COM object; the answer is of the same kind and counted.
    unsafe {
        object.query(&UNWRAPPED, &mut inner).ok().ok()?;
        (!inner.is_null()).then(|| T::from_raw(inner))
    }
}

type Create = unsafe extern "system" fn(
    *mut c_void,
    *mut c_void,
    HWND,
    *const DXGI_SWAP_CHAIN_DESC1,
    *const DXGI_SWAP_CHAIN_FULLSCREEN_DESC,
    *mut c_void,
    *mut *mut c_void,
) -> HRESULT;
type Present = unsafe extern "system" fn(*mut c_void, u32, u32) -> HRESULT;
type Present1 = unsafe extern "system" fn(*mut c_void, u32, u32, *const c_void) -> HRESULT;
type Execute = unsafe extern "system" fn(*mut c_void, u32, *const *mut c_void);

thread_local! {
    /// Inside a present of the game's, or work of ours: other hooks leave it alone.
    static OURS: Cell<bool> = const { Cell::new(false) };
}

pub fn ours<T>(work: impl FnOnce() -> T) -> T {
    let before = OURS.replace(true);
    let result = work();
    OURS.set(before);
    result
}

/// Before the game has a window: from now on we hear of each swap chain.
pub fn install() -> std::result::Result<(), String> {
    type Factory = unsafe extern "system" fn(u32, *const GUID, *mut *mut c_void) -> HRESULT;
    // SAFETY: Windows' own library, and its function by its signature. The object is let go again,
    // its table stays with the library.
    unsafe {
        let library = LoadLibraryExW(w!("dxgi.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).map_err(|e| e.to_string())?;
        let make: Factory = std::mem::transmute(GetProcAddress(library, s!("CreateDXGIFactory2")).ok_or("no CreateDXGIFactory2")?);
        let mut raw = std::ptr::null_mut();
        make(0, &IDXGIFactory2::IID, &mut raw).ok().map_err(|e| e.to_string())?;
        let factory = IDXGIFactory2::from_raw(raw);
        hook::slot(factory.as_raw(), 15, create as *const () as usize, &CREATE);
    }
    Ok(())
}

/// Whether a swap chain is too small for the game. Other mods make such a one in a hidden window to learn where its
/// functions are, and throw both away. (KZIOX Neural does this when the world is there: 3D went away with that window.)
/// 0 stands for the size of the window.
// ponytail: by size alone. A larger test window still fools us: then take the window of the chain that presents.
fn for_a_test(width: u32, height: u32) -> bool {
    (1..320).contains(&width) || (1..200).contains(&height)
}

unsafe extern "system" fn create(
    this: *mut c_void,
    queue: *mut c_void,
    window: HWND,
    desc: *const DXGI_SWAP_CHAIN_DESC1,
    full: *const DXGI_SWAP_CHAIN_FULLSCREEN_DESC,
    output: *mut c_void,
    chain: *mut *mut c_void,
) -> HRESULT {
    // (By now the runner knows how large its pictures are.)
    squeezed::put_back();
    // SAFETY: what was there before us, with what it was called with; then only live objects.
    unsafe {
        let original: Create = std::mem::transmute(CREATE.load(Ordering::Acquire));
        let result = original(this, queue, window, desc, full, output, chain);
        if result.is_ok() && !OURS.get() && !chain.is_null() && !(*chain).is_null() && window.0 as isize != OUR_WINDOW.load(Ordering::Acquire) {
            if for_a_test((*desc).Width, (*desc).Height) {
                log(&format!("another mod's swap chain for a test, {}x{}: left alone", (*desc).Width, (*desc).Height));
                return result;
            }
            match ID3D12CommandQueue::from_raw_borrowed(&queue).and_then(|q| q.cast::<ID3D12CommandQueue>().ok()) {
                Some(queue) => {
                    // (ReShade draws its menu and effects in its own present and then calls the true one. We listen at
                    // the true one, so they are in the picture that we take. Its object keeps the true one alive.)
                    let inner = IDXGISwapChain3::from_raw_borrowed(&*chain).and_then(unwrapped);
                    let (wrapped, chain) = (inner.is_some(), inner.as_ref().map_or(*chain, |c| c.as_raw()));
                    hook::slot(chain, 8, present as *const () as usize, &PRESENT);
                    hook::slot(chain, 22, present1 as *const () as usize, &PRESENT1);
                    hook::slot(queue.as_raw(), 10, execute as *const () as usize, &EXECUTE);
                    log(&format!("the game's window has a swap chain, {}x{} in format {}{}", (*desc).Width, (*desc).Height, (*desc).Format.0, if wrapped { ", inside ReShade's" } else { "" }));
                    if let Err(e) = scene::install(&queue) {
                        log(&format!("rays: both eyes share one scene: {e}"));
                    }
                    if let Err(e) = interface::install(&queue) {
                        log(&format!("interface: it stays in the picture: {e}"));
                    }
                    GAME_WINDOW.store(window.0 as isize, Ordering::Release);
                    let mut chains = CHAINS.lock().unwrap_or_else(|e| e.into_inner());
                    chains.retain(|c| c.0 != chain as usize);
                    // (Our own work goes to the true queue: in its present, ReShade does not see to ours.)
                    chains.push((chain as usize, unwrapped(&queue).unwrap_or(queue)));
                }
                None => log("a swap chain without a D3D12 queue: left alone"),
            }
        }
        result
    }
}

unsafe extern "system" fn execute(this: *mut c_void, count: u32, lists: *const *mut c_void) {
    // SAFETY: as in `create`.
    unsafe {
        if pass().is_some() && !OURS.get() && let Some(queue) = ID3D12CommandQueue::from_raw_borrowed(&this) {
            let mut busy = BUSY.lock().unwrap_or_else(|e| e.into_inner());
            if !busy.iter().any(|q| q.as_raw() == this) {
                busy.push(queue.clone());
            }
        }
        let original: Execute = std::mem::transmute(EXECUTE.load(Ordering::Acquire));
        original(this, count, lists);
    }
}

/// What both presents do around the one that was asked for.
fn around(this: *mut c_void, flags: u32, original: impl FnOnce() -> HRESULT) -> HRESULT {
    let queue = (!OURS.get() && flags & DXGI_PRESENT_TEST.0 == 0)
        .then(|| CHAINS.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|c| c.0 == this as usize).map(|c| c.1.clone()))
        .flatten();
    let Some(queue) = queue else { return original() };
    ours(|| {
        // SAFETY: the game's live swap chain, on the thread that presents it.
        if let Some(chain) = unsafe { IDXGISwapChain3::from_raw_borrowed(&this) } {
            let index = unsafe { chain.GetCurrentBackBufferIndex() };
            if let Ok(buffer) = unsafe { chain.GetBuffer::<ID3D12Resource>(index) } {
                interface::presents(index, &buffer);
            }
            picture(chain, &queue);
        }
        let result = original();
        PRESENTS.fetch_add(1, Ordering::Release);
        result
    })
}

unsafe extern "system" fn present(this: *mut c_void, interval: u32, flags: u32) -> HRESULT {
    // SAFETY: as in `create`.
    around(this, flags, || unsafe { std::mem::transmute::<usize, Present>(PRESENT.load(Ordering::Acquire))(this, interval, flags) })
}

unsafe extern "system" fn present1(this: *mut c_void, interval: u32, flags: u32, how: *const c_void) -> HRESULT {
    // SAFETY: as in `create`.
    around(this, flags, || unsafe { std::mem::transmute::<usize, Present1>(PRESENT1.load(Ordering::Acquire))(this, interval, flags, how) })
}

/// Waits until the runner has shown the pictures that it still had, and gives how many came.
pub fn settle() -> u64 {
    // Three pictures at 30 a second. (Each that comes begins the time anew.)
    const QUIET: Duration = Duration::from_millis(100);
    let (before, begun) = (presents(), Instant::now());
    let (mut last, mut since) = (before, begun);
    while since.elapsed() < QUIET && begun.elapsed() < Duration::from_secs(1) {
        std::thread::sleep(Duration::from_millis(1));
        let now = presents();
        if now != last {
            (last, since) = (now, Instant::now());
        }
    }
    last - before
}

/// Waits until the card is done with all that the title gave it for this pass.
pub fn wait_for_card(limit: Duration) -> bool {
    let mut queues = std::mem::take(&mut *BUSY.lock().unwrap_or_else(|e| e.into_inner()));
    if let Some(chain) = CHAINS.lock().unwrap_or_else(|e| e.into_inner()).last()
        && !queues.contains(&chain.1)
    {
        queues.push(chain.1.clone());
    }
    let waits = || -> Result<Vec<(ID3D12Fence, ID3D12CommandQueue)>> {
        queues
            .iter()
            // SAFETY: live queues.
            .filter(|q| unsafe { q.GetDesc() }.Type != D3D12_COMMAND_LIST_TYPE_COPY)
            .map(|queue| unsafe {
                let mut device: Option<ID3D12Device> = None;
                queue.GetDevice(&mut device)?;
                let fence: ID3D12Fence = device.unwrap().CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
                queue.Signal(&fence, 1)?;
                Ok((fence, queue.clone()))
            })
            .collect()
    };
    let Ok(fences) = waits() else { return false };
    let until = Instant::now() + limit;
    // SAFETY: live fences.
    while fences.iter().any(|(fence, _)| unsafe { fence.GetCompletedValue() } < 1) {
        if Instant::now() >= until {
            // The card still signals them: they stay.
            std::mem::forget(fences);
            return false;
        }
        std::thread::sleep(Duration::from_micros(100));
    }
    true
}

// --- The pictures ----------------------------------------------------------------------------------

static CARD: Mutex<Option<Card>> = Mutex::new(None);
static FAILED: AtomicBool = AtomicBool::new(false);

fn picture(chain: &IDXGISwapChain3, queue: &ID3D12CommandQueue) {
    let (face, sheets) = (interface::left_out(), panes::laid());
    if !shows() {
        return;
    }
    let mut card = CARD.lock().unwrap_or_else(|e| e.into_inner());
    let done = (|| {
        if card.as_ref().is_none_or(|c| c.queue != *queue) {
            *card = None;
            *card = Some(Card::new(queue)?);
        }
        card.as_mut().unwrap().take(chain, pass(), face, sheets)
    })();
    if let Err(e) = done {
        log(&format!("the picture failed, 3D is off for this run: {e}"));
        FAILED.store(true, Ordering::Relaxed);
    }
}

const TURNS: usize = 4;
/// What the program of a turn reads: `Left`, `Right`, `Face`, `Dark` and `Light` there.
const VIEWS: u32 = 5;
const BUFFERS: u32 = 3;

/// What we have on the card.
struct Card {
    queue: ID3D12CommandQueue,
    device: ID3D12Device,
    list: ID3D12GraphicsCommandList,
    allocators: Vec<(ID3D12CommandAllocator, u64)>,
    turn: usize,
    fence: ID3D12Fence,
    sent: u64,
    event: HANDLE,
    root: ID3D12RootSignature,
    views: ID3D12DescriptorHeap,
    targets: ID3D12DescriptorHeap,
    eyes: Option<Eyes>,
    out: Option<Out>,
    things: interface::Things,
    /// The menu's picture where the card reads it, and which one it is.
    panel: (ID3D12Resource, u32),
    /// The interface that each turn read.
    faces: [Option<ID3D12Resource>; TURNS],
    /// The same for the distances of the fast way.
    planes: [Option<ID3D12Resource>; TURNS],
}

/// The last picture of each eye. Both rest as copy targets.
struct Eyes {
    pictures: [ID3D12Resource; 2],
    pipeline: ID3D12PipelineState,
    size: (u64, u32),
    format: DXGI_FORMAT,
}

/// The swap chain of our window.
struct Out {
    chain: IDXGISwapChain3,
    buffers: Vec<ID3D12Resource>,
    size: (u32, u32),
    format: DXGI_FORMAT,
}

// SAFETY: D3D12 objects belong to no thread, and `CARD` lets in one at a time.
unsafe impl Send for Card {}

const SHADER: &str = r"
cbuffer Look : register(b0) {
    float2 Fit;
    float Apart; // how far apart the horizon lies in the two halves
    float Near; // the same, less by this over the distance, for a thing
    uint What;
    float Pixel; // a quarter of a pixel, as a part of the picture in the direction it is squeezed in
    uint PanelHeight; // 0: there is no menu
    uint PanelWidth;
};
Texture2D<float4> Left : register(t0);
Texture2D<float4> Right : register(t1); // the fast way: one over the distance of each place in Left
Texture2D<float4> Face : register(t2); // the interface, its colours times how much it covers
ByteAddressBuffer Things : register(t3); // the distance of the thing in each cell, 0: in the screen
ByteAddressBuffer Panel : register(t4);
Texture2D<float4> Dark : register(t5); // the runner's panels over black
Texture2D<float4> Light : register(t6); // the same over white
SamplerState Smooth : register(s0);
// Of a picture of 1920 x 1080, as in `panel`.
// `over`: how many of its dots a pixel covers.
float3 with_panel(float3 c, float2 half_uv, float2 over) {
    int2 size = int2(PanelWidth, PanelHeight);
    float2 at = half_uv * float2(1920, 1080) - float2((1920 - size.x) / 2, min(90, (1080 - size.y) / 2));
    if (at.x < 0 || at.y < 0 || at.x >= size.x || at.y >= size.y) return c;
    float4 sum = 0; // its colours are times how much it covers
    [loop] for (int i = 0; i < 4; ++i) {
        int2 p = clamp(int2(at + (i - 1.5) / 4 * over), 0, size - 1);
        uint dot = Panel.Load((p.y * size.x + p.x) * 4);
        sum += float4(dot >> 16 & 255, dot >> 8 & 255, dot & 255, dot >> 24) / 255.0;
    }
    return c * (1 - sum.a / 4) + sum.rgb / 4;
}
static const uint FACE = 1, THINGS = 2, SWAPPED = 4, FAST = 8, STACKED = 16, PANES = 32;
static const float2 CELLS = float2(120, 68);
void vs(uint id : SV_VertexID, out float4 at : SV_Position, out float2 uv : TEXCOORD) {
    uv = float2((id << 1) & 2, id & 2);
    at = float4(uv * float2(2, -2) + float2(-1, 1), 0, 1);
}
// Two looks beside each other: a pixel can be four of its texels wide.
float4 face_at(float2 p, float2 aside) {
    return (Face.SampleLevel(Smooth, p - aside, 0) + Face.SampleLevel(Smooth, p + aside, 0)) / 2;
}
float distance_in(int2 c) {
    // `?:` reads either way: the place has to be in the buffer always.
    int2 there = clamp(c, 0, int2(CELLS) - 1);
    float z = asfloat(Things.Load((there.y * int(CELLS.x) + there.x) * 4));
    return all(there == c) ? z : 0;
}
// The interface with its things moved to their depth, each over what stays in the screen.
float4 with_things(float2 p, float2 aside, float horizon, float near) {
    int2 here = int2(floor(p * CELLS));
    float4 c = distance_in(here) > 0 ? 0 : face_at(p, aside);
    [loop] for (int x = -12; x <= 12; ++x) {
        int2 from = here + int2(x, 0);
        float z = distance_in(from);
        if (z <= 0) continue;
        float2 at = p - float2(clamp(horizon - near / z, -0.1, 0.1), 0);
        if (any(int2(floor(at * CELLS)) != from)) continue;
        float4 thing = face_at(at, aside);
        c = thing + c * (1 - thing.a);
    }
    return c;
}
// --- The fast way (from the Fast mode of the Vodka build) ---
static const int STEPS = 48;
// Where things stand: 1 is endlessly far, 0 the screen. Nearer ones than this move as if they were here.
static const float NEAREST = -2.0;
float in_metres() { return Near / abs(Apart); } // the convergence
static const float STEP = (1 - NEAREST) / STEPS;
// A near thing is taken to be this thick. Farther behind it the line goes on.
static const float THICK = 2 * STEP + 0.04;
// So many dots of the background beside a near thing have some of its colour.
static const float RIM = 2;
// What is mirrored into a place never drawn is taken from this much of the way: farther off are other things.
static const float SHORT = 0.7;
// The nearest of the four depths around `at`. The depth is coarser than the picture and wobbles by half
// its pixel, so a near thing must reach over all of its own colour. At an edge the colour says which of
// both sides it is: else a rim of the background goes with the near thing.
float stands(float2 at) {
    float4 d = Right.Gather(Smooth, at);
    float most = max(max(d.x, d.y), max(d.z, d.w)), least = min(min(d.x, d.y), min(d.z, d.w));
    float near = max(1 - in_metres() * most, NEAREST), far = max(1 - in_metres() * least, NEAREST);
    [branch] if (far - near > THICK) {
        float2 size;
        Right.GetDimensions(size.x, size.y);
        float2 first = floor(at * size - 0.5) + 0.5;
        static const float2 PLACES[4] = { float2(0, 1), float2(1, 1), float2(1, 0), float2(0, 0) }; // as `Gather` has them
        float4 sides[2] = { (float4)0, (float4)0 };
        [unroll] for (int i = 0; i < 4; ++i)
            sides[d[i] > (most + least) / 2] += float4(Left.SampleLevel(Smooth, (first + PLACES[i]) / size, 0).rgb, 1);
        float3 c = Left.SampleLevel(Smooth, at, 0).rgb;
        float to_near = dot(abs(c - sides[1].rgb / sides[1].a), 1), to_far = dot(abs(c - sides[0].rgb / sides[0].a), 1);
        if (to_far * 1.5 < to_near) return far;
    }
    return near;
}
// What an eye sees at `uv` whose horizon lies `place` beside that of the picture.
float3 seen_from(float2 uv, float place) {
    // The line this eye looks along crosses the picture as it goes away: from the nearest place.
    float open = uv.x - place, open_gap = -1;
    float behind = 1; // where the last thing stands that the line passed before
    float found = -10;
    [loop] for (int i = 0; i <= STEPS; ++i) {
        float t = NEAREST + STEP * i;
        float x = uv.x - place * t;
        float there = stands(float2(x, uv.y));
        float gap = there - t; // above 0: the line is still before what is drawn there
        if (gap > 0) { open = x; open_gap = gap; behind = there; continue; }
        if (-gap <= THICK) {
            // Between the last step and this one, unless an edge lies between them. Then it is a thing
            // whose edge the line meets only if it is still there at just its distance.
            if (i == 0) { found = x; break; }
            if (open_gap > 0 && open_gap <= THICK) { found = lerp(open, x, open_gap / (open_gap - gap)); break; }
            if (open_gap > 0) {
                float there_too = stands(float2(uv.x - place * there, uv.y));
                if (abs(there_too - there) < THICK) { found = uv.x - place * there_too; break; }
            }
        }
        open_gap = -1;
    }
    float2 size;
    Left.GetDimensions(size.x, size.y);
    float2 dot = 1 / size;
    float away = sign(place);
    // The first dots beside a near thing are mixed with its colour: they are not the background's.
    if (found > -5) {
        float here = stands(float2(found, uv.y));
        if (stands(float2(found - away * RIM * dot.x, uv.y)) < here - THICK) { open = found; behind = here; found = -10; }
    }
    if (found < -5) {
        // This place was never drawn. What lies beside it goes on, mirrored at the edge: so there is no seam.
        float under = uv.x - place * behind, covered = open - place * STEP;
        [loop] for (int k = 0; k < 4; ++k) {
            float half_way = (open + covered) / 2;
            if (stands(float2(half_way, uv.y)) < behind - THICK) covered = half_way; else open = half_way;
        }
        float edge = open + away * RIM * dot.x;
        float reach = max((edge - under) * away, 0) * SHORT;
        [loop] for (int n = 0; n < 4; ++n) {
            if (stands(float2(edge + away * reach, uv.y)) > behind - THICK) break;
            reach /= 2;
        }
        // Softer the farther in, for nobody knows what is there.
        float soft = min(reach * size.x / 40, 1.5) * dot.y;
        float3 c = 0;
        [unroll] for (int m = -2; m <= 2; ++m) c += Left.SampleLevel(Smooth, float2(edge + away * reach, uv.y + m * soft), 0).rgb;
        return c / 5;
    }
    return found == saturate(found) ? Left.SampleLevel(Smooth, float2(found, uv.y), 0).rgb : 0;
}
float4 ps(float4 at : SV_Position, float2 uv : TEXCOORD) : SV_Target {
    bool stacked = What & STACKED;
    bool right = (stacked ? uv.y : uv.x) >= 0.5;
    float2 in_half = stacked ? float2(uv.x, frac(uv.y * 2)) : float2(frac(uv.x * 2), uv.y);
    float2 p = (in_half - 0.5) / Fit + 0.5;
    if (any(p != saturate(p))) return float4(0, 0, 0, 1);
    float horizon = right ? Apart / 2 : -Apart / 2;
    float2 q = p - float2(horizon, 0);
    float3 c;
    [branch] if (What & FAST) c = seen_from(p, horizon);
    else {
        c = right ? Right.SampleLevel(Smooth, q, 0).rgb : Left.SampleLevel(Smooth, q, 0).rgb;
        if (any(q != saturate(q))) c = 0;
    }
    float2 aside = stacked ? float2(0, Pixel) : float2(Pixel, 0);
    if (What & FACE) {
        float4 i;
        // Things are where the title's camera has them: that is the left eye, or the middle in the fast way.
        float near = right != ((What & SWAPPED) != 0) ? Near : 0;
        if (What & FAST) near = horizon * in_metres();
        [branch] if (What & THINGS) i = with_things(p, aside, horizon, near);
        else i = face_at(p, aside);
        c = i.rgb + c * (1 - i.a);
    }
    [branch] if (What & PANES) {
        float3 dark = (Dark.SampleLevel(Smooth, p - aside, 0).rgb + Dark.SampleLevel(Smooth, p + aside, 0).rgb) / 2;
        float3 light = (Light.SampleLevel(Smooth, p - aside, 0).rgb + Light.SampleLevel(Smooth, p + aside, 0).rgb) / 2;
        c = c * saturate(light - dark) + dark;
    }
    float2 pixel = float2(abs(ddx(uv.x)), abs(ddy(uv.y)));
    if (PanelHeight) c = with_panel(c, in_half, stacked ? float2(0, pixel.y * 2 * 1080) : float2(pixel.x * 2 * 1920, 0));
    return float4(c, 1);
}";

pub fn compiled(source: &str, entry: windows::core::PCSTR, target: windows::core::PCSTR) -> Result<ID3DBlob> {
    let mut code = None;
    // SAFETY: a text with its length, and names with an end.
    unsafe { D3DCompile(source.as_ptr() as _, source.len(), None, None, None, entry, target, 0, 0, &mut code, None)? };
    Ok(code.unwrap())
}

pub fn bytes(blob: &ID3DBlob) -> &[u8] {
    // SAFETY: the blob's own memory.
    unsafe { std::slice::from_raw_parts(blob.GetBufferPointer() as *const u8, blob.GetBufferSize()) }
}

/// How much of an eye's area the picture fills in each direction. `out`: our whole window.
/// An area twice as wide as a screen (or, for `stacked` pictures, twice as high) holds two whole
/// pictures, any other one two squeezed ones.
pub fn fit(out: (u32, u32), picture: (u64, u32), stacked: bool) -> [f32; 2] {
    let whole = out.0 as f32 / out.1 as f32;
    let area = match stacked {
        false if whole > 3.0 => whole / 2.0,
        true if whole < 1.2 => whole * 2.0,
        _ => whole,
    };
    let picture = picture.0 as f32 / picture.1 as f32;
    [(picture / area).min(1.0), (area / picture).min(1.0)]
}

pub fn barrier(resource: &ID3D12Resource, before: D3D12_RESOURCE_STATES, after: D3D12_RESOURCE_STATES) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                // SAFETY: borrowed: the list does not keep it, so no count changes.
                pResource: unsafe { std::mem::transmute_copy(resource) },
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: before,
                StateAfter: after,
            }),
        },
        ..Default::default()
    }
}

impl Card {
    fn new(queue: &ID3D12CommandQueue) -> Result<Self> {
        // SAFETY: plain calls of D3D12 with descriptions that live as long as each call.
        unsafe {
            let mut device: Option<ID3D12Device> = None;
            queue.GetDevice(&mut device)?;
            let device = device.unwrap();
            let allocators = (0..TURNS)
                .map(|_| Ok((device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?, 0)))
                .collect::<Result<Vec<(ID3D12CommandAllocator, u64)>>>()?;
            let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocators[0].0, None)?;
            list.Close()?;
            let range = |first, count| D3D12_DESCRIPTOR_RANGE {
                RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
                NumDescriptors: count,
                BaseShaderRegister: first,
                OffsetInDescriptorsFromTableStart: D3D12_DESCRIPTOR_RANGE_OFFSET_APPEND,
                ..Default::default()
            };
            // (The two buffers lie between them.)
            let ranges = [range(0, 3), range(5, VIEWS - 3)];
            let parameters = [
                D3D12_ROOT_PARAMETER {
                    ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
                    Anonymous: D3D12_ROOT_PARAMETER_0 { Constants: D3D12_ROOT_CONSTANTS { Num32BitValues: 8, ..Default::default() } },
                    ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
                },
                D3D12_ROOT_PARAMETER {
                    ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                    Anonymous: D3D12_ROOT_PARAMETER_0 {
                        DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE { NumDescriptorRanges: ranges.len() as u32, pDescriptorRanges: ranges.as_ptr() },
                    },
                    ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
                },
                D3D12_ROOT_PARAMETER {
                    ParameterType: D3D12_ROOT_PARAMETER_TYPE_SRV,
                    Anonymous: D3D12_ROOT_PARAMETER_0 { Descriptor: D3D12_ROOT_DESCRIPTOR { ShaderRegister: 3, RegisterSpace: 0 } },
                    ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
                },
                D3D12_ROOT_PARAMETER {
                    ParameterType: D3D12_ROOT_PARAMETER_TYPE_SRV,
                    Anonymous: D3D12_ROOT_PARAMETER_0 { Descriptor: D3D12_ROOT_DESCRIPTOR { ShaderRegister: 4, RegisterSpace: 0 } },
                    ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
                },
            ];
            let sampler = D3D12_STATIC_SAMPLER_DESC {
                Filter: D3D12_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
                AddressV: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
                AddressW: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
                ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
                ..Default::default()
            };
            let desc = D3D12_ROOT_SIGNATURE_DESC {
                NumParameters: parameters.len() as u32,
                pParameters: parameters.as_ptr(),
                NumStaticSamplers: 1,
                pStaticSamplers: &sampler,
                ..Default::default()
            };
            let mut blob = None;
            D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None)?;
            Ok(Self {
                queue: queue.clone(),
                list,
                allocators,
                turn: 0,
                fence: device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?,
                sent: 0,
                event: CreateEventW(None, false, false, None)?,
                root: device.CreateRootSignature(0, bytes(&blob.unwrap()))?,
                views: device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: VIEWS * TURNS as u32,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })?,
                targets: device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                    NumDescriptors: BUFFERS,
                    ..Default::default()
                })?,
                eyes: None,
                out: None,
                things: interface::Things::new(&device)?,
                panel: (
                    interface::buffer_in(&device, (panel::MOST * PANELS * 4) as u64, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_GENERIC_READ)?,
                    0,
                ),
                faces: Default::default(),
                planes: Default::default(),
                device,
            })
        }
    }

    /// Waits until the card reached `number` of our own work.
    fn reach(&self, number: u64) -> Result<()> {
        // SAFETY: our fence and event.
        unsafe {
            if self.fence.GetCompletedValue() < number {
                self.fence.SetEventOnCompletion(number, self.event)?;
                WaitForSingleObject(self.event, 2000);
            }
        }
        Ok(())
    }

    /// Keeps what `chain` is about to present for `pass`, and shows both eyes when both are there.
    /// `face`: the interface, if it is not in the picture. `sheets`: the runner's panels, the same.
    fn take(&mut self, chain: &IDXGISwapChain3, pass: Option<u32>, face: Option<(ID3D12Resource, DXGI_FORMAT)>, sheets: Option<panes::Sheets>) -> Result<()> {
        // SAFETY: the back buffer of the live chain, used in this call only.
        let buffer: ID3D12Resource = unsafe { chain.GetBuffer(chain.GetCurrentBackBufferIndex())? };
        let mut desc = unsafe { buffer.GetDesc() };
        let middle = interface::middle((desc.Width as u32, desc.Height));
        if let Some([_, _, w, h]) = middle {
            (desc.Width, desc.Height) = (w.into(), h);
        }
        self.make_eyes(&desc)?;
        let shows = pass != Some(0) && self.make_out()?;

        self.turn = (self.turn + 1) % TURNS;
        self.reach(self.allocators[self.turn].1)?;
        let shot = shows && SHOT.swap(false, Ordering::Relaxed);
        let mut read = None;
        // SAFETY: our own list, with an allocator the card is done with; all objects live on.
        unsafe {
            let allocator = &self.allocators[self.turn].0;
            allocator.Reset()?;
            self.list.Reset(allocator, None)?;
            let eyes = self.eyes.as_ref().unwrap();
            let eye = &eyes.pictures[pass.unwrap_or(0) as usize];
            self.list.ResourceBarrier(&[barrier(&buffer, D3D12_RESOURCE_STATE_PRESENT, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
            match middle {
                None => self.list.CopyResource(eye, &buffer),
                Some([x, y, w, h]) => {
                    let whole = |of: &ID3D12Resource| D3D12_TEXTURE_COPY_LOCATION {
                        pResource: std::mem::transmute_copy(of),
                        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
                    };
                    let part = D3D12_BOX { left: x, top: y, front: 0, right: x + w, bottom: y + h, back: 1 };
                    self.list.CopyTextureRegion(&whole(eye), 0, 0, 0, &whole(&buffer), Some(&part));
                }
            }
            self.list.ResourceBarrier(&[barrier(&buffer, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_PRESENT)]);
            if shows {
                let plane = interface::nearness().filter(|_| pass.is_none() && twice_wanted() && settings().fast);
                // Things have a distance only in a pair, whose left eye was measured, and in the fast way.
                let scene = face.as_ref().filter(|_| pass.is_some() || plane.is_some()).and_then(|_| interface::distances());
                if let (Some((texture, format)), Some(scene)) = (&face, &scene) {
                    let follow = self.things.follow();
                    self.things.find(&self.list, (texture, *format), scene, follow);
                }
                let menu = self.panel()?;
                self.draw(menu, pass.is_some(), plane.as_ref(), face.as_ref().map(|f| (&f.0, f.1)), scene.is_some(), sheets.as_ref().map(|s| &s.pictures));
                self.planes[self.turn] = plane;
                self.faces[self.turn] = face.map(|f| f.0);
                if shot {
                    read = Some(self.copy_out()?);
                }
            }
            self.list.Close()?;
            self.queue.ExecuteCommandLists(&[Some(self.list.cast()?)]);
            self.sent += 1;
            self.queue.Signal(&self.fence, self.sent)?;
            self.allocators[self.turn].1 = self.sent;
            if let Some((buffer, desc)) = read {
                self.reach(self.sent)?;
                match save("s3d", &buffer, &desc) {
                    Ok(path) => log(&format!("picture saved: {}", path.display())),
                    Err(e) => log(&format!("the picture was not saved: {e}")),
                }
            }
            if shows {
                // No wait for the screen here: this is the game's thread. No tearing either.
                self.out.as_ref().unwrap().chain.Present(0, DXGI_PRESENT(0)).ok()?;
                PICTURES.fetch_add(1, Ordering::Relaxed);
                if pass == Some(1) {
                    PAIRS.fetch_add(1, Ordering::Release);
                }
            }
        }
        Ok(())
    }

    /// Hands the card the menu's picture if it is a new one. Its width and height, or nought.
    fn panel(&mut self) -> Result<[u32; 2]> {
        let picture = panel::PICTURE.lock().unwrap_or_else(|e| e.into_inner());
        if picture.turn != self.panel.1 && picture.height > 0 {
            // SAFETY: a buffer for the processor of this size.
            unsafe {
                let mut at = std::ptr::null_mut();
                self.panel.0.Map(0, Some(&D3D12_RANGE::default()), Some(&mut at))?;
                let to = at.cast::<u32>().add(panel_place(picture.turn));
                std::ptr::copy_nonoverlapping(picture.dots.as_ptr(), to, picture.dots.len().min(panel::MOST));
                self.panel.0.Unmap(0, None);
            }
            self.panel.1 = picture.turn;
        }
        Ok([picture.width, picture.height])
    }

    fn make_eyes(&mut self, desc: &D3D12_RESOURCE_DESC) -> Result<()> {
        let size = (desc.Width, desc.Height);
        panes::make(&self.device, desc)?;
        if self.eyes.as_ref().is_some_and(|e| e.size == size && e.format == desc.Format) {
            return Ok(());
        }
        self.reach(self.sent)?;
        self.eyes = None;
        self.out = None;
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let texture = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: desc.Width,
            Height: desc.Height,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: desc.Format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            ..Default::default()
        };
        let make = || {
            let mut made: Option<ID3D12Resource> = None;
            // SAFETY: a plain call with descriptions that live as long as it.
            unsafe { self.device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &texture, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut made)? };
            Ok::<_, windows::core::Error>(made.unwrap())
        };
        let (vs, ps) = (compiled(SHADER, s!("vs"), s!("vs_5_0"))?, compiled(SHADER, s!("ps"), s!("ps_5_0"))?);
        let code = |blob| D3D12_SHADER_BYTECODE { pShaderBytecode: bytes(blob).as_ptr() as _, BytecodeLength: bytes(blob).len() };
        let mut pipeline = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
            // SAFETY: borrowed for the call below.
            pRootSignature: unsafe { std::mem::transmute_copy(&self.root) },
            VS: code(&vs),
            PS: code(&ps),
            SampleMask: u32::MAX,
            RasterizerState: D3D12_RASTERIZER_DESC { FillMode: D3D12_FILL_MODE_SOLID, CullMode: D3D12_CULL_MODE_NONE, ..Default::default() },
            PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
            NumRenderTargets: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            ..Default::default()
        };
        pipeline.RTVFormats[0] = desc.Format;
        pipeline.BlendState.RenderTarget[0].RenderTargetWriteMask = D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8;
        self.eyes = Some(Eyes {
            pictures: [make()?, make()?],
            // SAFETY: as above.
            pipeline: unsafe { self.device.CreateGraphicsPipelineState(&pipeline)? },
            size,
            format: desc.Format,
        });
        Ok(())
    }

    /// The swap chain of our window at the window's size, or `false`: there is no window to see.
    fn make_out(&mut self) -> Result<bool> {
        use windows::Win32::UI::WindowsAndMessaging::GetClientRect;
        let window = HWND(OUR_WINDOW.load(Ordering::Acquire) as _);
        let mut area = RECT::default();
        // SAFETY: a plain query; a window that is gone gives an error.
        unsafe { GetClientRect(window, &mut area)? };
        let size = (area.right as u32, area.bottom as u32);
        if size.0 < 64 || size.1 < 64 {
            return Ok(false);
        }
        let format = self.eyes.as_ref().unwrap().format;
        if self.out.as_ref().is_some_and(|o| o.size == size && o.format == format) {
            return Ok(true);
        }
        self.reach(self.sent)?;
        self.out = None;
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: size.0,
            Height: size.1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: BUFFERS,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
            Scaling: DXGI_SCALING_STRETCH,
            ..Default::default()
        };
        // SAFETY: plain calls with a description that lives as long as them.
        unsafe {
            let factory: IDXGIFactory2 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))?;
            let chain: IDXGISwapChain3 = factory.CreateSwapChainForHwnd(&self.queue, window, &desc, None, None)?.cast()?;
            let _ = factory.MakeWindowAssociation(window, DXGI_MWA_NO_WINDOW_CHANGES | DXGI_MWA_NO_ALT_ENTER);
            let step = self.device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV) as usize;
            let mut at = self.targets.GetCPUDescriptorHandleForHeapStart();
            let mut buffers = Vec::new();
            for i in 0..BUFFERS {
                let buffer: ID3D12Resource = chain.GetBuffer(i)?;
                self.device.CreateRenderTargetView(&buffer, None, at);
                at.ptr += step;
                buffers.push(buffer);
            }
            log(&format!("3D window {}x{}, each eye from {:?}", size.0, size.1, self.eyes.as_ref().unwrap().size));
            self.out = Some(Out { chain, buffers, size, format });
        }
        Ok(true)
    }

    /// Records both eyes, side by side or the left one above the right one, into our back buffer. `pair`: there are two; else one for both,
    /// which `plane` makes two of.
    /// `face` lies over them; `things`: parts of it have a distance. `sheets`: the runner's panels, over black and over white.
    ///
    /// # Safety
    /// The list is open, and the eyes and the window's chain are there.
    unsafe fn draw(&self, [width, height]: [u32; 2], pair: bool, plane: Option<&ID3D12Resource>, face: Option<(&ID3D12Resource, DXGI_FORMAT)>, things: bool, sheets: Option<&[ID3D12Resource; 2]>) {
        let (eyes, out) = (self.eyes.as_ref().unwrap(), self.out.as_ref().unwrap());
        let now = settings();
        // SAFETY: by the caller.
        unsafe {
            let index = out.chain.GetCurrentBackBufferIndex() as usize;
            let target = &out.buffers[index];
            let both = if pair { [0, 1] } else { [0, 0] };
            let both = if now.swap { [both[1], both[0]] } else { both };
            let step = self.device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize;
            let mut at = self.views.GetCPUDescriptorHandleForHeapStart();
            at.ptr += step * VIEWS as usize * self.turn;
            for picture in [&eyes.pictures[both[0]], plane.unwrap_or(&eyes.pictures[both[1]])] {
                self.device.CreateShaderResourceView(picture, None, at);
                at.ptr += step;
            }
            let (texture, format) = face.map_or((None, DXGI_FORMAT_R8G8B8A8_UNORM), |f| (Some(f.0), f.1));
            self.device.CreateShaderResourceView(texture, Some(&interface::viewed(format)), at);
            for i in 0..2 {
                at.ptr += step;
                self.device.CreateShaderResourceView(sheets.map(|s| &s[i]), Some(&interface::viewed(eyes.format)), at);
            }
            let mut table = self.views.GetGPUDescriptorHandleForHeapStart();
            table.ptr += (step * VIEWS as usize * self.turn) as u64;
            let mut view = self.targets.GetCPUDescriptorHandleForHeapStart();
            view.ptr += self.device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV) as usize * index;

            let read = |on: bool| {
                let (a, b) = (D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE);
                eyes.pictures.each_ref().map(|p| if on { barrier(p, a, b) } else { barrier(p, b, a) })
            };
            self.list.ResourceBarrier(&read(true));
            self.list.ResourceBarrier(&[barrier(target, D3D12_RESOURCE_STATE_PRESENT, D3D12_RESOURCE_STATE_RENDER_TARGET)]);
            // Eyes that are swapped look the same way apart: only the pictures change sides.
            let [x, y] = fit(out.size, (eyes.size.0 * squeezed::wider(), eyes.size.1), now.stacked);
            let apart = if !pair && plane.is_none() { 0.0 } else if now.swap { -crate::strength() } else { crate::strength() };
            let (w, h) = out.size;
            let what = u32::from(face.is_some()) | u32::from(things) << 1 | u32::from(now.swap) << 2 | u32::from(plane.is_some()) << 3 | u32::from(now.stacked) << 4 | u32::from(sheets.is_some()) << 5;
            let pixel = 0.25 / if now.stacked { y * h as f32 / 2.0 } else { x * w as f32 / 2.0 };
            let look = [x.to_bits(), y.to_bits(), apart.to_bits(), crate::drawn().to_bits(), what, pixel.to_bits(), height, width];
            let shown = self.things.shown();
            let (written, readable) = (D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE);
            if things {
                self.list.ResourceBarrier(&[barrier(shown, written, readable)]);
            }
            let sheet = |before, after| sheets.map(|s| s.each_ref().map(|s| barrier(s, before, after)));
            if let Some(read) = sheet(D3D12_RESOURCE_STATE_RENDER_TARGET, readable) {
                self.list.ResourceBarrier(&read);
            }
            self.list.SetDescriptorHeaps(&[Some(self.views.clone())]);
            self.list.SetGraphicsRootSignature(&self.root);
            self.list.SetPipelineState(&eyes.pipeline);
            self.list.SetGraphicsRoot32BitConstants(0, look.len() as u32, look.as_ptr() as _, 0);
            self.list.SetGraphicsRootDescriptorTable(1, table);
            self.list.SetGraphicsRootShaderResourceView(2, shown.GetGPUVirtualAddress());
            self.list.SetGraphicsRootShaderResourceView(3, self.panel.0.GetGPUVirtualAddress() + panel_place(self.panel.1) as u64 * 4);
            self.list.RSSetViewports(&[D3D12_VIEWPORT { Width: w as f32, Height: h as f32, MaxDepth: 1.0, ..Default::default() }]);
            self.list.RSSetScissorRects(&[RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 }]);
            self.list.OMSetRenderTargets(1, Some(&view), false, None);
            self.list.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            self.list.DrawInstanced(3, 1, 0, 0);
            self.list.ResourceBarrier(&[barrier(target, D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_PRESENT)]);
            self.list.ResourceBarrier(&read(false));
            if let Some(drawn) = sheet(readable, D3D12_RESOURCE_STATE_RENDER_TARGET) {
                self.list.ResourceBarrier(&drawn);
            }
        }
    }

    /// Records a copy of our back buffer into memory that we can read.
    ///
    /// # Safety
    /// As [`Card::draw`], after it.
    unsafe fn copy_out(&self) -> Result<(ID3D12Resource, D3D12_PLACED_SUBRESOURCE_FOOTPRINT)> {
        let out = self.out.as_ref().unwrap();
        // SAFETY: by the caller.
        unsafe {
            let from = &out.buffers[out.chain.GetCurrentBackBufferIndex() as usize];
            let (mut place, mut size) = (D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(), 0);
            self.device.GetCopyableFootprints(&from.GetDesc(), 0, 1, 0, Some(&mut place), None, None, Some(&mut size));
            let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Width: size,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                ..Default::default()
            };
            let mut buffer: Option<ID3D12Resource> = None;
            self.device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut buffer)?;
            let buffer = buffer.unwrap();
            let to = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&buffer),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: place },
            };
            let source = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(from),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            };
            self.list.ResourceBarrier(&[barrier(from, D3D12_RESOURCE_STATE_PRESENT, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
            self.list.CopyTextureRegion(&to, 0, 0, 0, &source, None);
            self.list.ResourceBarrier(&[barrier(from, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_PRESENT)]);
            Ok((buffer, place))
        }
    }
}

/// Writes the picture in `buffer` as a `.bmp` file into the folder `shots` beside the add-on.
pub fn save(name: &str, buffer: &ID3D12Resource, place: &D3D12_PLACED_SUBRESOURCE_FOOTPRINT) -> std::result::Result<std::path::PathBuf, String> {
    let (w, h, pitch) = (place.Footprint.Width as usize, place.Footprint.Height as usize, place.Footprint.RowPitch as usize);
    let format = place.Footprint.Format;
    let color = |pixel: u32| match format {
        DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_R8G8B8A8_UNORM_SRGB => Some([(pixel >> 16) as u8, (pixel >> 8) as u8, pixel as u8]),
        DXGI_FORMAT_B8G8R8A8_UNORM | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB => Some([pixel as u8, (pixel >> 8) as u8, (pixel >> 16) as u8]),
        DXGI_FORMAT_R10G10B10A2_UNORM => Some([(pixel >> 22) as u8, (pixel >> 12) as u8, (pixel >> 2) as u8]),
        _ => None,
    };
    color(0).ok_or_else(|| format!("no way to save format {}", format.0))?;
    let mut data = std::ptr::null_mut();
    // SAFETY: memory for reading that the card is done with.
    unsafe { buffer.Map(0, None, Some(&mut data)).map_err(|e| e.to_string())? };
    let row = (w * 3).next_multiple_of(4);
    let mut file = Vec::with_capacity(54 + row * h);
    file.extend(b"BM");
    for number in [(54 + row * h) as u32, 0, 54, 40, w as u32, (h as i32).wrapping_neg() as u32, 24 << 16 | 1, 0, 0, 0, 0, 0, 0] {
        file.extend(number.to_le_bytes());
    }
    for y in 0..h {
        for x in 0..w {
            // SAFETY: inside the picture.
            file.extend(color(unsafe { (data as *const u8).add(y * pitch + x * 4).cast::<u32>().read_unaligned() }).unwrap());
        }
        file.resize(54 + row * (y + 1), 0);
    }
    // SAFETY: mapped above.
    unsafe { buffer.Unmap(0, None) };
    let folder = crate::folder().join("shots");
    let time = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |t| t.as_millis());
    let path = folder.join(format!("{name}-{time}.bmp"));
    std::fs::create_dir_all(&folder).and_then(|()| std::fs::write(&path, file)).map_err(|e| e.to_string())?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::{fit, for_a_test};

    #[test]
    fn a_small_swap_chain_is_not_the_games() {
        assert!(for_a_test(64, 64) && for_a_test(1, 1) && for_a_test(100, 100));
        assert!(!for_a_test(3840, 1080) && !for_a_test(960, 1080) && !for_a_test(640, 360) && !for_a_test(0, 0));
    }

    #[test]
    fn a_picture_keeps_its_shape_on_each_screen() {
        assert_eq!(fit((3840, 1080), (1920, 1080), false), [1.0, 1.0]);
        assert_eq!(fit((1920, 1080), (1920, 1080), true), [1.0, 1.0]);
        assert_eq!(fit((1920, 2160), (1920, 1080), true), [1.0, 1.0]);
        assert_eq!(fit((1920, 1080), (2560, 1440), false), [1.0, 1.0]);
        let [x, y] = fit((2560, 1600), (2560, 1440), false);
        assert!(x == 1.0 && (y - 0.9).abs() < 1e-6);
    }
}
