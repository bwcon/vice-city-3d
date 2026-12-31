//! The panels of Tequila's native version (its menu, the figures of how the game runs, notices) in pictures
//! of half the width. It lays them over the squeezed picture texel for texel, so stretched they are twice
//! too wide. Here its own draw of each goes into pictures of ours that have the full width, and `screen`
//! lays those over both eyes.
//!
//! What its draw does not keep is how much a panel covers. So each is drawn over black and over white: the
//! difference is what shines through.

use std::cell::Cell;
use std::ffi::c_void;
use std::mem::offset_of;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::{Interface, Result};

use crate::{interface, squeezed};

/// What a panel's draw sets: left, top, width, height, and how bright white is. Since 1.0.0 three noughts more.
pub const NUMBERS: usize = 5;
/// Since 1.0.0 Tequila gives these numbers in memory of its own, unless this is said before its renderer begins.
pub const SAYS: (&str, &str) = ("LARP_PC_PANEL_CBV", "0");
const GROUNDS: [[f32; 4]; 2] = [[0.0; 4], [1.0; 4]];

/// The panels over black and over white. Both rest as render targets.
#[derive(Clone)]
pub struct Sheets {
    pub pictures: [ID3D12Resource; 2],
    targets: ID3D12DescriptorHeap,
    /// Of the runner's picture, half as wide as these are.
    of: (u32, u32),
    format: DXGI_FORMAT,
}

static SHEETS: Mutex<Option<Sheets>> = Mutex::new(None);
/// A panel lies in them since the last present.
static LAID: AtomicBool = AtomicBool::new(false);
/// Tequila's menu was among them, and is among those that are shown.
static MENU: [AtomicBool; 2] = [AtomicBool::new(false), AtomicBool::new(false)];
static SCISSORS: AtomicUsize = AtomicUsize::new(0);
type Scissors = unsafe extern "system" fn(*mut c_void, u32, *const RECT);

thread_local! {
    /// The list that this thread draws a present with.
    static PRESENT: Cell<usize> = const { Cell::new(0) };
    /// Where the panel goes whose numbers were just set.
    static NEXT: Cell<Option<RECT>> = const { Cell::new(None) };
}

/// The slot of a list's table that is ours, with what goes there and the place for what was there.
pub fn slot() -> (usize, usize, &'static AtomicUsize) {
    (offset_of!(ID3D12GraphicsCommandList_Vtbl, RSSetScissorRects) / 8, scissors as *const () as usize, &SCISSORS)
}

/// Makes the sheets for pictures as `desc` says, if they are half as wide as they are shown.
pub fn make(device: &ID3D12Device, desc: &D3D12_RESOURCE_DESC) -> Result<()> {
    let mut sheets = SHEETS.lock().unwrap_or_else(|e| e.into_inner());
    let of = (desc.Width as u32, desc.Height);
    if squeezed::wider() == 1 || sheets.as_ref().is_some_and(|s| (s.of, s.format) == (of, desc.Format)) {
        return Ok(());
    }
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let texture = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: desc.Width * squeezed::wider(),
        Height: desc.Height,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: desc.Format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        ..Default::default()
    };
    // SAFETY: plain calls with descriptions that live as long as them.
    unsafe {
        let targets: ID3D12DescriptorHeap =
            device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV, NumDescriptors: 2, ..Default::default() })?;
        let step = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV) as usize;
        let make = |i: usize| {
            let clear = D3D12_CLEAR_VALUE { Format: desc.Format, Anonymous: D3D12_CLEAR_VALUE_0 { Color: GROUNDS[i] } };
            let mut made: Option<ID3D12Resource> = None;
            device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &texture, D3D12_RESOURCE_STATE_RENDER_TARGET, Some(&clear), &mut made)?;
            let mut at = targets.GetCPUDescriptorHandleForHeapStart();
            at.ptr += step * i;
            device.CreateRenderTargetView(made.as_ref(), None, at);
            Ok::<_, windows::core::Error>(made.unwrap())
        };
        let new = Sheets { pictures: [make(0)?, make(1)?], targets, of, format: desc.Format };
        // (A list of the runner's may still draw into the old ones: they stay. The size changes hardly ever.)
        std::mem::forget(sheets.replace(new));
    }
    Ok(())
}

/// The sheets, if a panel was laid into them for the present now going on.
pub fn laid() -> Option<Sheets> {
    PRESENT.set(0);
    NEXT.set(None);
    MENU[1].store(MENU[0].swap(false, Ordering::AcqRel), Ordering::Release);
    LAID.swap(false, Ordering::AcqRel).then(|| SHEETS.lock().unwrap_or_else(|e| e.into_inner()).clone()).flatten()
}

/// Whether Tequila's menu shows. It is narrower than where Tequila takes it to be, which matters to the mouse.
pub fn menu() -> bool {
    MENU[1].load(Ordering::Acquire)
}

/// Where a panel goes in a picture of the full width, from its place in one of `width`: what is in the middle
/// stays there, and what is at a side keeps its distance from it.
fn moved(x: u32, w: u32, width: u32) -> u32 {
    let (left, right) = (x, width - x - w);
    match left.abs_diff(right) {
        0..=1 => width - w / 2,
        _ if left < right => x,
        _ => x + width,
    }
}

/// `list` gets the numbers `given`. If they are a panel's: where its left is to be, which is the first of them.
pub fn numbers(list: *mut c_void, given: &[u32]) -> Option<u32> {
    if squeezed::wider() == 1 {
        return None;
    }
    if given.len() >= interface::PRESENT_NUMBERS {
        let sheets = SHEETS.lock().unwrap_or_else(|e| e.into_inner());
        let size = sheets.as_ref()?.of;
        if given[1] == given[0].wrapping_add(1) && [given[4], given[5]] == [size.0 as f32, size.1 as f32].map(f32::to_bits) {
            PRESENT.set(list as usize);
        }
        return None;
    }
    let &[x, y, w, h, _, ref more @ ..] = given else { return None };
    if more.iter().any(|&n| n != 0) || PRESENT.get() != list as usize {
        return None;
    }
    let of = SHEETS.lock().unwrap_or_else(|e| e.into_inner()).as_ref()?.of;
    let inside = |at: u32, n: u32, all: u32| n > 0 && at.checked_add(n).is_some_and(|end| end <= all);
    if !inside(x, w, of.0) || !inside(y, h, of.1) {
        return None;
    }
    // (Only the menu is in the middle both ways.)
    if x.abs_diff(of.0 - x - w) <= 1 && y.abs_diff(of.1 - y - h) <= 1 {
        MENU[0].store(true, Ordering::Release);
    }
    let x = moved(x, w, of.0);
    NEXT.set(Some(RECT { left: x as i32, top: y as i32, right: (x + w) as i32, bottom: (y + h) as i32 }));
    Some(x)
}

/// A panel's draw sets its numbers and texels, then this, and then draws.
unsafe extern "system" fn scissors(this: *mut c_void, count: u32, rects: *const RECT) {
    // SAFETY: what was there before us, with what it was called with; the list is open, and this thread's.
    unsafe {
        let original: Scissors = std::mem::transmute(SCISSORS.load(Ordering::Acquire));
        if let Some(room) = NEXT.take()
            && let Some(sheets) = SHEETS.lock().unwrap_or_else(|e| e.into_inner()).clone()
            && let Some(list) = ID3D12GraphicsCommandList::from_raw_borrowed(&this)
            && let Some(step) = step(list)
        {
            let first = sheets.targets.GetCPUDescriptorHandleForHeapStart();
            let targets = [0, 1].map(|i| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: first.ptr + step * i });
            if !LAID.swap(true, Ordering::AcqRel) {
                for (at, ground) in targets.iter().zip(&GROUNDS) {
                    list.ClearRenderTargetView(*at, ground, None);
                }
            }
            let [width, height] = [sheets.of.0 * squeezed::wider() as u32, sheets.of.1].map(|n| n as f32);
            list.RSSetViewports(&[D3D12_VIEWPORT { Width: width, Height: height, MaxDepth: 1.0, ..Default::default() }]);
            original(this, 1, &room);
            list.OMSetRenderTargets(1, Some(&targets[0]), false, None);
            list.DrawInstanced(3, 1, 0, 0);
            // The runner's own draw comes next.
            list.OMSetRenderTargets(1, Some(&targets[1]), false, None);
            return;
        }
        if count == 1 && let Some(list) = ID3D12GraphicsCommandList::from_raw_borrowed(&this) {
            interface::layer(list, &*rects);
        }
        original(this, count, rects);
    }
}

fn step(list: &ID3D12GraphicsCommandList) -> Option<usize> {
    let mut device: Option<ID3D12Device> = None;
    // SAFETY: plain questions to a live list.
    unsafe {
        list.GetDevice(&mut device).ok()?;
        Some(device?.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV) as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panel_keeps_its_place_in_a_wider_picture() {
        assert_eq!(moved(12, 300, 960), 12);
        assert_eq!(moved(960 - 300 - 12, 300, 960), 1920 - 300 - 12);
        assert_eq!((moved(230, 500, 960), moved(230, 501, 960)), (710, 710));
        assert_eq!(moved(0, 960, 960), 480);
    }
}
